//! Top-level Iced `Message` enum and supporting payload types for `FolioApp`.

use super::{
    BlockExportAction, BlockFlagAction, EntitiesInspectorAction, FileMenuSubmenu, FontChoice,
    FocusDimmingChoice, HeadingAlignmentChoice, IntegrationsAction, LeftDrawer, MetadataAction,
    PlacementChoice, RasterChoice, RightDrawer, SearchPanelMode, SelectionFormatAction,
    SessionTimerAction, SettingsTab, StyleChoice, ThemeChoice, UnsavedDialogAction, UpdateAction,
    VideoPlayerAction, WorkerEvent,
};
use crate::command_palette::PaletteMessage;
use crate::doc_widget::DocumentSignal;
use crate::render_list::FocusFilter;
use crate::settings::AuthorField;
use crate::workspace::{DropZone, PaneId};
use folio_cite::{
    BibliographyPlacement, CitationKind, CitationSearchIndex, LibraryFilter, MetadataUpdate,
};
use folio_core::{BlockType, KeymapMode};
use folio_integrations::firefox_sync::{CloudSyncBatch, FirefoxSyncCredentials};
use folio_typo::AlignmentMode;
use iced::window;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportFormat {
    pub label: &'static str,
    pub ext: &'static str,
}

/// Index update applied by `FolioApp::update` when a background library task finishes.
#[derive(Debug, Clone)]
pub enum LibraryIndexUpdate {
    Replace(Arc<CitationSearchIndex>),
    RemoveUrl(String),
    RemoveDomain(String),
}

/// Top-level Iced messages (kept off the hot typing path; only fired on chrome,
/// citation triggers, drags, drawer interactions, and typed worker push events).
#[derive(Debug, Clone)]
pub enum Message {
    Document(DocumentSignal),
    Worker(WorkerEvent),

    // Workspace & draggable tabs
    NewTabInPane(PaneId),
    SelectTab(PaneId, usize),
    CloseTab(PaneId, usize),
    TabDragStart(PaneId, usize, String),
    TabHoverDrop(Option<(PaneId, DropZone)>),
    TabExitDrop(PaneId, DropZone),
    TabDropOn(PaneId, DropZone),
    TabDragCancel,

    // Custom titlebar & window controls
    TitlebarDrag,
    WindowDragResize(window::Direction),
    WindowMinimize,
    WindowToggleMaximize,
    WindowMaximizedQueried(window::Id, bool),
    WindowOpened(window::Id, iced::Size),
    WindowResized(iced::Size),
    WindowFocused,
    ClipboardFocusProbeReady(u64, Option<String>),
    PlatformSafeInsetsChanged(crate::platform::SafeInsets),
    WindowScaleFactorObserved(f32),
    WindowSystemMenu,
    WindowClose,

    // File menu, Save As, recent files, and export actions
    ToggleFileMenu,
    CloseFileMenu,
    SetFileMenuSubmenu(FileMenuSubmenu),
    HoverFileMenuSubmenu(FileMenuSubmenu),
    HoverBlockMenuSubmenu(Option<folio_core::BlockFlagKind>),
    OpenFileDialog,
    OpenRecentFile(PathBuf),
    FileDropped(PathBuf),
    ClearRecentFiles,
    SaveActiveDocument,
    SaveAsActiveDocument,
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
    OpenOrInsertDocumentMetadata,

    // Typography, focus, and citation preferences
    SelectArticleFont(FontChoice),
    SelectTheme(ThemeChoice),
    SystemAppearanceChanged(crate::theme::SystemAppearance),
    SelectDefaultCitationStyle(StyleChoice),
    SelectDefaultPlacement(BibliographyPlacement),
    SelectDocumentCitationStyle(StyleChoice),
    SelectDocumentPlacement(PlacementChoice),
    ResetDocumentCitationsToDefault,
    SetAlignment(AlignmentMode),
    SetHeadingAlignment(HeadingAlignmentChoice),
    SetRasterMode(RasterChoice),
    SetLigatures(bool),
    SetHyphenation(bool),
    SetHangingPunctuation(bool),
    SetFocusDimming(FocusDimmingChoice),
    CycleFocusDimming,
    SetTypewriter(bool),
    ToggleTypewriter,
    SetShowPageBreaks(bool),
    TogglePageBreaks,
    SetShowScriptPageBreaks(bool),
    SetFocusFilter(FocusFilter),
    StepFocusFilter(isize),
    ClearFocusFilter,
    FocusEntityAtCaret,
    SetShowStatusBar(bool),
    SetHideStatusBarInFocus(bool),
    SetKeymap(KeymapMode),
    SetWordStarRing(crate::wordstar_grammar::WordStarRingMode),
    WordStarCtrlChanged(bool),
    WordStarDwellTimeout(u64),
    WordStarSlot {
        slot: crate::wordstar_grammar::WordStarSlot,
        select: bool,
        from_mouse: bool,
    },
    SetSpellcheck(bool),
    SetSmartQuotes(bool),
    SetAutosave(bool),
    SetConfirmBlockDelete(bool),
    SetReduceMotion(bool),
    AutosaveTick,
    RequestQuit,
    UnsavedDialog(UnsavedDialogAction),
    StepGhostMinChars(i8),
    SetAuthorField(AuthorField, String),
    ToggleChrome,
    StepFontSize(f32),
    StepLineHeight(f32),
    StepMeasure(f32),

    // Left Document panel (Outline, Search, Spelling), right Sources panel, and Settings modal
    ToggleWorkbench,
    ToggleOutline,
    SelectLeftDrawer(LeftDrawer),
    ToggleLeftDrawer(LeftDrawer),
    ToggleDocumentMapSection(u64),
    MoveDocumentMapBlocks {
        range: std::ops::Range<usize>,
        target_gap: usize,
    },
    ScrollActivePaneFromMap {
        delta_y: f64,
    },
    ScrubActivePaneFromMap(f64),
    ToggleRightPanel,
    SelectRightDrawer(RightDrawer),
    ToggleDrawer(RightDrawer),
    DismissOverlaySidebars,
    ToggleSettings,
    SelectSettingsTab(SettingsTab),
    OpenSettingsTab(SettingsTab),
    SettingsNavigateBack,
    CloseSettings,
    DismissOverlay,
    JumpToBlock(usize),
    BookmarksQueryChanged(String),
    BookmarksPageStep(isize),
    SetLibraryFilter(LibraryFilter),
    CiteBookmarkKey(String),
    ForgetUrl(String),
    ForgetDomain(String),

    // Direct Firefox Sync cloud account & on-demand favicons
    StartFirefoxSyncSignIn,
    FxaRedirectInputChanged(String),
    CompleteFirefoxSyncSignIn,
    CancelFirefoxSyncSignIn,
    CopyFirefoxAuthUrl,
    FirefoxSignInFinished(Result<FirefoxSyncCredentials, String>),
    TriggerCloudSync,
    CloudSyncFinished(Result<(FirefoxSyncCredentials, CloudSyncBatch), String>),
    DisconnectFirefoxSync,
    FaviconFetched(String, Option<Vec<u8>>),

    // Notion-style hover block inserter, left drag gripper, block selection, and image blocks
    OpenInsertPicker(PaneId, usize, f32, f32),
    OpenInsertBelowPickerFocused,
    OpenConvertPickerFocused,
    InsertBlockType(PaneId, usize, BlockType),
    InsertPickerClipboardLoaded(Option<String>),
    InsertPickerPasteBlocks(PaneId, usize),
    PasteBlocksBelow(PaneId, usize),
    PasteBlocksBelowReady(PaneId, usize, Option<String>),
    BlockPickerQueryChanged(String),
    BlockPickerGridStep(isize),
    BlockPickerSubmit,
    ReplaceImageBlock(PaneId, usize),
    ReplaceTransclusionBlock(PaneId, usize),
    RefreshTransclusions,
    ResolveExternalDiskConflict {
        canon_path: PathBuf,
        reload: bool,
    },
    BlockGripperPress(PaneId, usize, f32, f32),
    BlockDragMove(f32),
    TouchBlockDragMove(f32),
    BlockDragRelease,
    ShiftHeldChanged(bool),
    DeleteSelectedBlocks,
    BlockMenuConvert(PaneId, usize, BlockType),
    ConfirmConvertToMetadata,
    CancelConvertToMetadata,
    ToggleConvertToMetadataChoice,
    SubmitConvertToMetadataChoice,
    BlockMenuCopy(PaneId, usize),
    BlockMenuCut(PaneId, usize),
    BlockMenuDuplicate(PaneId, usize),
    BlockMenuDelete(PaneId, usize),
    RequestDeleteBlocks(PaneId, usize),
    ToggleDeleteBlocksDontAskAgain(bool),
    ConfirmDeleteBlocks,
    CancelDeleteBlocks,
    ToggleDualDialogue(usize),
    AddAltLine(usize),
    CycleAltLine {
        block_idx: usize,
        forward: bool,
    },
    SelectionFormat(SelectionFormatAction),
    BlockExport(BlockExportAction),
    VideoPlayer(VideoPlayerAction),
    UnicodePicker(crate::unicode_picker::UnicodePickerAction),

    // Floating right-click context menu
    ContextCut,
    ContextCopy,
    ContextPaste,
    ContextPasteReady(Option<String>),
    ContextSelectAll,
    ContextUndo,
    ContextRedo,
    ContextInsertCitation,
    ContextOpenLink(PaneId, String),

    // Autocomplete & enrichment
    AcceptAutocompleteIndex(usize),
    AcceptSlashBlockType(BlockType),
    CloseAutocomplete,
    TriggerEnrich(String),
    EnrichmentFinished {
        cite_key: String,
        result: Result<MetadataUpdate, String>,
    },

    // Citation metadata modal editor
    OpenCitationEditor(String),
    CloseCitationEditor,
    EditorTitleChanged(String),
    EditorAuthorsChanged(String),
    EditorDateChanged(String),
    EditorAccessedChanged(String),
    EditorEntryTypeSelected(CitationKind),
    EditorContainerChanged(String),
    EditorPublisherChanged(String),
    EditorVolumeChanged(String),
    EditorIssueChanged(String),
    EditorPagesChanged(String),
    EditorDoiChanged(String),
    EnrichFromEditor,
    SaveCitationEditor,

    // Background worker completions (zero SQLite / Hayagriva on UI thread)
    LibraryReloaded {
        toast: String,
        domains_to_warm: Vec<String>,
        index_update: Option<LibraryIndexUpdate>,
    },

    // Kill ring fuzzy picker (`C-c y` / `M-y`)
    KillRingQueryChanged(String),
    KillRingPick(usize),
    CloseKillRingPicker,

    // Spellcheck controls, right-click suggestions, and Spelling minimap drawer
    ToggleSpellcheck,
    ApplySpellSuggestion {
        block: usize,
        raw_range: std::ops::Range<usize>,
        word: String,
        replacement: String,
    },
    AddWordToDictionary(String),
    IgnoreWordInSession(String),
    StepSpellingIssue {
        forward: bool,
    },
    FocusSpellingIssueAt(usize),
    AutoCorrectFocusedIssue,
    AutoCorrectAllIssues,
    CancelSpellFixAll,

    // Document Search & Replace panel (Emacs smart-case regex, editable preview, session ignores)
    OpenSearchPanel {
        replace: bool,
    },
    SetSearchMode(SearchPanelMode),
    SearchQueryChanged(String),
    SearchReplacementChanged(String),
    SearchPreviewOverrideChanged(String),
    ResetSearchPreviewOverride,
    ToggleSearchRegex,
    ToggleSearchExactCase,
    SetSearchBlockScope(folio_core::BlockKindMask),
    StepSearchMatch {
        forward: bool,
    },
    FocusSearchMatchAt(usize),
    ReplaceFocusedSearchMatch,
    ReplaceAllSearchMatches,
    CancelReplaceAll,
    IgnoreFocusedSearchMatch,
    ClearIgnoredSearchMatches,

    // Spotlight Command Palette
    Palette(PaletteMessage),

    // Per-block flags, metadata, and unified Entities Inspector
    BlockFlag(BlockFlagAction),
    Metadata(MetadataAction),
    EntitiesInspector(EntitiesInspectorAction),
    SessionTimer(SessionTimerAction),
    SessionTimerTick,
    Integrations(IntegrationsAction),
    Update(UpdateAction),

    // Motion clock & Focus Veil (subscribed strictly while animations are active -> 0% idle CPU)
    MotionFrame(crate::platform::Instant),
    FocusVeilTimeout,
    FocusVeilWake,
    TouchLongPressTick {
        pane_id: PaneId,
        seq: u64,
    },

    // Headless GPU screenshot verification (`FOLIO_SCREENSHOT_OUT`)
    DiagnosticCaptureStage(u8),
    DiagnosticScreenshotReady(window::Screenshot),
}
