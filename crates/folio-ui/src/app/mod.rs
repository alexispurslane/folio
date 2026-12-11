//! Folio Iced 0.14 application shell integrating draggable split-pane tabs,
//! direct wgpu `DocumentWidget` panes, WAL-safe Firefox bookmark sync,
//! `[@` fuzzy citation autocomplete, Hayagriva MLA/Chicago live formatting,
//! Document Citations & windowed All Bookmarks drawers, and Emacs kill-ring search.

mod block_export;
mod citations_ops;
mod document_ops;
mod inspector_view;
mod link_ops;
mod margin_comments;
mod overlays;
mod palette_view;
mod search_ops;
mod search_view;
mod selection_toolbar;
mod settings_view;
mod test_helpers;
mod titlebar;
mod update;
mod update_actions;
mod video_ops;
mod widgets;
mod workspace_view;

pub use block_export::{
    BLOCK_EXPORT_DROPDOWN_ID, BLOCK_EXPORT_TRIGGER_ID, BibExportFormat, BlockExportAction,
    BlockExportKind, TableExportFormat,
};
pub use margin_comments::{
    BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID, BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_FLAG_CRITIQUE_ID,
    BLOCK_MENU_FLAG_TODO_ID, BLOCK_MENU_TOGGLE_CRITIQUE_ID, BLOCK_MENU_TOGGLE_TODO_ID,
    BlockFlagAction, CommentEditorState, MARGIN_COMMENT_AUTHOR_ID, MARGIN_COMMENT_EDITOR_ID,
    MARGIN_COMMENT_INPUT_ID, MARGIN_GUTTER_MIN_WIDE_PX, MarginCommentPlacement, MarginViewportSlice,
    VisibleCommentAnchor, collect_visible_comment_anchors, compute_margin_comment_placement,
    elevated_comment_card_style, margin_comment_key_binding, resting_comment_card_style,
};
pub use search_ops::{SearchPanelMode, SearchPanelState};
pub use selection_toolbar::{
    SELECTION_LINK_BUTTON_ID, SELECTION_LINK_INPUT_ID, SELECTION_TOOLBAR_ID, SelectionFormatAction,
};
pub use video_ops::VideoPlayerAction;
pub use widgets::{ShortcutContext, ShortcutDispatch, map_global_shortcut};

use crate::command_palette::{PaletteMessage, PaletteUsageEntry};
use crate::doc_map::{DocumentMapSource, VIRTUAL_WINDOW_BLOCK_THRESHOLD};
use crate::doc_widget::{DocumentSignal, LiveTabModel, SharedRenderServices};
use crate::font_preview::{FontPreviewKey, FontPreviewViewport, render_font_preview_rgba};
use crate::render_list::{
    FocusDimmingMode, SearchHighlightOverlay, UiBlockCache, VisibleBlockRect, VisibleCitationRect,
};
use crate::search_worker::{SearchWorker, SharedSearchCache};
use crate::settings::{
    AppSettings, DocumentCitationSettings, MAX_RECENT_FILES, OpenTypeSettings, PanelSettings,
    SETTINGS_SCHEMA_VERSION, default_settings_path,
};
use crate::theme::PaperTheme;
use crate::wgpu_doc::SharedGlyphAtlas;
use crate::workspace::{DocId, DropZone, PaneId, PaneRect, TabId, WorkspaceLayout};
use arc_swap::ArcSwap;
use citations_ops::{FaviconQueue, StoreWriteOp};
use crossbeam_channel::Sender;
use folio_cite::{
    BibliographyPlacement, CitationDocConfig, CitationKind, CitationSearchIndex, CitationStore,
    CitationStyle, CitationWorker, CitationWorkerHooks, CloudSyncBatch, FirefoxSyncCredentials,
    FirefoxSyncWatcher, LibraryFilter, ManualCitationLink, MetadataUpdate, PendingFxAuth,
    SearchHit, SharedCitationCache,
};
use folio_core::{
    BlockType, CitationTrigger, DocIndexSubscriber, DocumentBuffer, DocumentIndexHub, HeadingEntry,
    KeyPrefix, KeymapMode, SharedDocument, extract_headings,
};
use folio_spell::{PersonalDictionary, SharedSpellCache, SpellDictionary, SpellWorker};
use folio_typo::{
    AlignmentMode, ArticleFont, FontLibrary, HeightConvergenceWorker, MathLayoutEngine,
    ParagraphLayoutEngine, RasterMode, Rect, TypographyConfig, clamped_frame_typography,
};
use iced::widget::image;
use iced::{Color, Event, Font, Subscription, Task, Theme, event, mouse, time, window};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use widgets::{default_welcome_markdown, load_document_from_text};

pub(super) const BOOKMARKS_PAGE_SIZE: usize = 25;

/// Dependency-injected boot configuration allowing `FolioApp` to launch cleanly in both
/// production desktop mode and isolated headless test / PBT harnesses.
pub struct FolioBootConfig {
    pub fonts: FontLibrary,
    pub spell_dict: Arc<SpellDictionary>,
    pub personal_dict: PersonalDictionary,
    pub cli_paths: Vec<PathBuf>,
    pub settings_path: Option<PathBuf>,
    pub citations_db_path: Option<PathBuf>,
    pub enable_firefox_watcher: bool,
    pub load_sync_creds: bool,
}

/// Snapshot of one visible leaf pane: its ID, normalized `[0.0, 1.0]^2` layout rect,
/// ordered tabs `(title, dirty)`, and active tab index.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneSnapshot {
    pub pane_id: PaneId,
    pub rect: PaneRect,
    pub tabs: Vec<(String, bool)>,
    pub active_tab: usize,
}

/// Snapshot of transient chrome overlays and tab-drag state for headless model-checking oracles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverlaySnapshot {
    pub settings_open: bool,
    pub file_menu_open: bool,
    pub is_dragging_tab: bool,
}

/// Read-only snapshot of observable `FolioApp` UI state for headless model-checking oracles.
#[derive(Debug, Clone, PartialEq)]
pub struct FolioUiSnapshot {
    pub panes: Vec<PaneSnapshot>,
    pub focused_pane: PaneId,
    pub is_single_pane: bool,
    pub active_doc_id: Option<DocId>,
    pub active_doc_title: Option<String>,
    pub active_doc_path: Option<PathBuf>,
    pub active_doc_dirty: bool,
    pub active_doc_blocks: Vec<(BlockType, String)>,
    pub active_doc_block_ids: Vec<u64>,
    pub active_doc_block_annotations: Vec<folio_core::BlockAnnotations>,
    pub active_doc_word_count: usize,
    pub active_doc_paragraph_count: usize,
    pub active_scroll_percent: u8,
    pub words_typed_today: u64,
    pub active_doc_citation_style: Option<CitationStyle>,
    pub active_doc_placement: Option<BibliographyPlacement>,
    pub active_doc_has_custom_citations: bool,
    pub active_doc_headings: Vec<(u8, String)>,
    pub default_citation_style: CitationStyle,
    pub default_placement: BibliographyPlacement,
    pub panels: PanelSettings,
    pub left_drawer_tab: LeftDrawer,
    pub right_drawer_tab: RightDrawer,
    pub overlays: OverlaySnapshot,
    pub settings_tab: SettingsTab,
    pub file_menu_sub: FileMenuSubmenu,
    pub recent_files: Vec<PathBuf>,
    pub spell_issue_count: usize,
    pub spell_issues: Vec<(usize, std::ops::Range<usize>, String)>,
    pub status_toast: String,
    pub persisted_settings: AppSettings,
}

/// Launches the Folio native desktop application.
pub fn run() -> iced::Result {
    let fonts = FontLibrary::load_default();
    let ui_font_bytes = fonts.ui_font_bytes();
    let ui_family_static: &'static str = Box::leak(fonts.ui_family.clone().into_boxed_str());
    let cli_paths: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();

    let mut app = iced::application(
        move || FolioApp::boot(fonts.clone(), cli_paths.clone()),
        FolioApp::update,
        FolioApp::view,
    )
    .title(FolioApp::title)
    .theme(FolioApp::theme)
    .style(FolioApp::style)
    .subscription(FolioApp::subscription)
    .window_size((1380.0, 900.0))
    .decorations(false)
    .transparent(true)
    .centered();

    if let Some(bytes) = ui_font_bytes {
        app = app
            .font(Cow::Owned((*bytes).clone()))
            .default_font(Font::with_name(ui_family_static));
    }

    app.run()
}

/// Which tab is active inside the left Document panel (`Outline`, `Search`, `Spelling`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum LeftDrawer {
    #[default]
    Outline,
    Search,
    Spelling,
}

/// Which tab is active inside the right Sources panel (`Citations`, `Library`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum RightDrawer {
    #[default]
    DocumentCitations,
    AllBookmarks,
}

/// Submenu expanded alongside the titlebar File dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileMenuSubmenu {
    #[default]
    None,
    Recent,
    Export,
}

/// Active category page inside the GNOME-style Settings modal sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Typography,
    Writing,
    Citations,
    FirefoxSync,
}

/// Mutually exclusive chrome overlay modal/dropdown state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ActiveChromeOverlay {
    #[default]
    None,
    Settings,
    FileMenu,
}

/// Window chrome, panel visibility, and modal/menu navigation state.
pub(super) struct ChromeState {
    pub(super) outline_open: bool,
    pub(super) right_panel_open: bool,
    pub(super) window_maximized: bool,
    pub(super) left_drawer_tab: LeftDrawer,
    pub(super) right_drawer_tab: RightDrawer,
    pub(super) settings_tab: SettingsTab,
    pub(super) file_menu_sub: FileMenuSubmenu,
    pub(super) active_overlay: ActiveChromeOverlay,
}

impl ChromeState {
    pub(super) fn from_settings(settings: &AppSettings) -> Self {
        Self {
            outline_open: settings.panels.outline_open,
            right_panel_open: settings.panels.right_panel_open,
            window_maximized: false,
            left_drawer_tab: settings.left_drawer_tab,
            right_drawer_tab: settings.right_drawer_tab,
            settings_tab: SettingsTab::Typography,
            file_menu_sub: FileMenuSubmenu::None,
            active_overlay: ActiveChromeOverlay::None,
        }
    }

    pub(super) fn settings_open(&self) -> bool {
        self.active_overlay == ActiveChromeOverlay::Settings
    }

    pub(super) fn file_menu_open(&self) -> bool {
        self.active_overlay == ActiveChromeOverlay::FileMenu
    }

    pub(super) fn open_file_menu(&mut self) {
        self.active_overlay = ActiveChromeOverlay::FileMenu;
        self.file_menu_sub = FileMenuSubmenu::None;
    }

    pub(super) fn close_file_menu(&mut self) {
        if self.active_overlay == ActiveChromeOverlay::FileMenu {
            self.active_overlay = ActiveChromeOverlay::None;
        }
        self.file_menu_sub = FileMenuSubmenu::None;
    }

    pub(super) fn open_settings(&mut self) {
        self.active_overlay = ActiveChromeOverlay::Settings;
        self.file_menu_sub = FileMenuSubmenu::None;
    }

    pub(super) fn close_settings(&mut self) {
        if self.active_overlay == ActiveChromeOverlay::Settings {
            self.active_overlay = ActiveChromeOverlay::None;
        }
    }
}

/// Global keyboard focus and modifier state shared with `DocumentWidget`'s Iced `Focusable` state.
pub(super) struct InputState {
    /// Active editor `PaneId` holding Iced keyboard focus (`0` when blurred or a chrome input is focused).
    pub(super) focused_editor_pane: Arc<AtomicU64>,
    pub(super) shift_held: bool,
}

/// Firefox Sync Cloud OAuth credentials, in-flight state, and pending sign-in flow.
pub(super) struct CloudSyncState {
    pub(super) creds: Option<FirefoxSyncCredentials>,
    pub(super) pending_fxa: Option<PendingFxAuth>,
    pub(super) fxa_redirect_input: String,
    pub(super) in_flight: bool,
}

/// Active tab drag state while dragging a tab pill across panes or drop zones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DraggedTab {
    pub(super) from_pane: PaneId,
    pub(super) from_tab_idx: usize,
    pub(super) title: String,
    /// Whether `from_pane` was already the focused pane when the drag started.
    /// Keeping a previously unfocused pane's header stable until pointer release prevents
    /// clicking an unfocused tab from shifting the document canvas underneath the pointer.
    pub(super) from_was_focused: bool,
}

/// Homologous presentation data for one row in the `[@` autocomplete popup, shared by both
/// newly typed/pasted links and pre-existing library entries so layout, spacing, and copy stay
/// identical.
pub(super) struct AutocompleteRowSpec<'a> {
    pub(super) domain: &'a str,
    pub(super) title: &'a str,
    pub(super) cite_key: &'a str,
    pub(super) source_tag: &'static str,
    pub(super) note: Option<String>,
    pub(super) badge: Option<&'static str>,
}

/// One-step manual URL/DOI option surfaced at index 0 inside `[@` autocomplete when the user
/// pastes or types a link not yet in the citation database.
#[derive(Debug, Clone)]
pub(super) struct ManualAutocompleteEntry {
    pub(super) link: ManualCitationLink,
    pub(super) preview_cite_key: String,
}

/// Active `[@` fuzzy citation autocomplete popup state.
#[derive(Debug, Clone)]
pub(super) struct AutocompleteState {
    pub(super) pane_id: PaneId,
    pub(super) trigger: CitationTrigger,
    pub(super) caret_rect: Rect,
    pub(super) manual_link: Option<ManualAutocompleteEntry>,
    pub(super) hits: Vec<SearchHit>,
    pub(super) exact_url_match: bool,
    pub(super) selected: usize,
}

impl AutocompleteState {
    pub(super) fn manual_offset(&self) -> usize {
        usize::from(self.manual_link.is_some())
    }

    pub(super) fn total_items(&self) -> usize {
        self.manual_offset() + self.hits.len()
    }
}

/// Active floating Emacs kill-ring fuzzy picker (`C-c y` or `M-y` outside yank chain).
#[derive(Debug, Clone)]
pub(super) struct KillRingPickerState {
    pub(super) pane_id: PaneId,
    pub(super) query: String,
}

/// Active Notion-style left-gripper drag state for block reordering.
#[derive(Debug, Clone)]
pub(super) struct BlockDragState {
    pub(super) pane_id: PaneId,
    pub(super) from_block: usize,
    pub(super) anchor_x: f32,
    pub(super) anchor_y: f32,
    pub(super) start_window_y: f32,
    pub(super) moved: bool,
    pub(super) drop_idx: usize,
    pub(super) drop_indicator_y: Option<f32>,
}

/// Floating block-type inserter popover opened from the hover `+` bar below a block.
#[derive(Debug, Clone)]
pub(super) struct InsertPickerState {
    pub(super) pane_id: PaneId,
    pub(super) after_block: usize,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) query: String,
    pub(super) selected: usize,
}

/// Floating block action menu opened by clicking (without dragging) a block's left gripper.
#[derive(Debug, Clone)]
pub(super) struct BlockMenuState {
    pub(super) pane_id: PaneId,
    pub(super) block_idx: usize,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) query: String,
    pub(super) selected: usize,
    pub(super) open_submenu: Option<folio_core::BlockFlagKind>,
}

/// Decoded handle and natural dimensions cached for a document Image block path.
pub(super) struct CachedImage {
    pub(super) handle: image::Handle,
    pub(super) width: u32,
    pub(super) height: u32,
}

/// Spelling context captured when the user right-clicks a red-underlined word.
#[derive(Debug, Clone)]
pub(super) struct ContextSpellHit {
    pub(super) block: usize,
    pub(super) raw_range: std::ops::Range<usize>,
    pub(super) word: String,
    pub(super) suggestions: Vec<String>,
}

/// Floating right-click editor context menu.
#[derive(Debug, Clone)]
pub(super) struct ContextMenuState {
    pub(super) pane_id: PaneId,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) has_selection: bool,
    pub(super) spell_hit: Option<ContextSpellHit>,
    pub(super) link_target: Option<String>,
}

/// Centered modal editor state for editing a stored citation's full scholarly metadata.
#[derive(Debug, Clone)]
pub(super) struct CitationEditorState {
    pub(super) cite_key: String,
    pub(super) url: String,
    pub(super) title: String,
    pub(super) authors: String,
    pub(super) date: String,
    pub(super) accessed_at: String,
    pub(super) entry_type: CitationKind,
    pub(super) container_title: String,
    pub(super) publisher: String,
    pub(super) volume: String,
    pub(super) issue: String,
    pub(super) pages: String,
    pub(super) doi: String,
    pub(super) enriching: bool,
}

/// One open Markdown document shared across any tabs/panes viewing it.
pub struct OpenDocument {
    pub id: DocId,
    pub path: Option<PathBuf>,
    pub title: String,
    pub doc: SharedDocument,
    pub dirty: bool,
    pub word_count: usize,
    pub paragraph_count: usize,
    pub headings: Vec<HeadingEntry>,
    pub outline_version: u64,
    pub collapsed_headings: Arc<std::collections::BTreeSet<u64>>,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
    pub has_custom_citation_settings: bool,
}

impl OpenDocument {
    /// Stable identifier recorded in `CitationStore` for document-usage tags.
    pub fn usage_tag(&self) -> String {
        if let Some(ref p) = self.path {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| p.display().to_string())
        } else {
            self.title.clone()
        }
    }
}

/// Wrapper types implementing `Display` cleanly for Folio dropdown controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontChoice(pub ArticleFont);
impl fmt::Display for FontChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeChoice(pub PaperTheme);
impl fmt::Display for ThemeChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleChoice(pub CitationStyle);
impl fmt::Display for StyleChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacementChoice(pub BibliographyPlacement);
impl fmt::Display for PlacementChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RasterChoice(pub RasterMode);
impl fmt::Display for RasterChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            RasterMode::Grayscale => f.write_str("Grayscale"),
            RasterMode::LcdSubpixel => f.write_str("LCD RGB subpixel"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusDimmingChoice(pub FocusDimmingMode);
impl fmt::Display for FocusDimmingChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            FocusDimmingMode::Off => f.write_str("Off"),
            FocusDimmingMode::Paragraph => f.write_str("Paragraph"),
            FocusDimmingMode::Sentence => f.write_str("Sentence"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportFormat {
    pub label: &'static str,
    pub ext: &'static str,
}

/// Top-level Iced messages (kept off the hot typing path; only fired on chrome,
/// citation triggers, drags, drawer interactions, and background ticks).
#[derive(Debug, Clone)]
pub enum Message {
    Document(DocumentSignal),
    ConvergenceTick,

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
    ClearRecentFiles,
    SaveActiveDocument,
    SaveAsActiveDocument,
    ExportMarkdown,
    ExportBibtex,
    ExportCslJson,
    ExportHayagrivaYaml,
    ExportHtml,

    // Typography, focus, and citation preferences
    SelectArticleFont(FontChoice),
    SelectTheme(ThemeChoice),
    SelectDefaultCitationStyle(StyleChoice),
    SelectDefaultPlacement(BibliographyPlacement),
    SelectDocumentCitationStyle(StyleChoice),
    SelectDocumentPlacement(PlacementChoice),
    ResetDocumentCitationsToDefault,
    SetAlignment(AlignmentMode),
    SetRasterMode(RasterChoice),
    SetLigatures(bool),
    SetHyphenation(bool),
    SetHangingPunctuation(bool),
    SetFocusDimming(FocusDimmingChoice),
    CycleFocusDimming,
    SetTypewriter(bool),
    ToggleTypewriter,
    SetShowStatusBar(bool),
    SetKeymap(KeymapMode),
    SetSpellcheck(bool),
    StepGhostMinChars(i8),
    ToggleChrome,
    StepFontSize(f32),
    StepLineHeight(f32),
    StepMeasure(f32),

    // Left Document panel (Outline, Search, Spelling), right Sources panel, and Settings modal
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
    ToggleSettings,
    SelectSettingsTab(SettingsTab),
    OpenSettingsTab(SettingsTab),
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
    InsertBlockType(PaneId, usize, BlockType),
    BlockPickerQueryChanged(String),
    BlockPickerSubmit,
    ReplaceImageBlock(PaneId, usize),
    BlockGripperPress(PaneId, usize, f32, f32),
    BlockDragMove(f32),
    BlockDragRelease,
    ShiftHeldChanged(bool),
    DeleteSelectedBlocks,
    BlockMenuConvert(PaneId, usize, BlockType),
    BlockMenuDuplicate(PaneId, usize),
    BlockMenuDelete(PaneId, usize),
    SelectionFormat(SelectionFormatAction),
    BlockExport(BlockExportAction),
    VideoPlayer(VideoPlayerAction),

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

    // Per-block flags and right-margin flag-tagged comments
    BlockFlag(BlockFlagAction),

    // Headless GPU screenshot verification (`FOLIO_SCREENSHOT_OUT`)
    DiagnosticCaptureStage(u8),
    DiagnosticScreenshotReady(window::Screenshot),
}

/// Root Iced application state for Folio.
pub struct FolioApp {
    pub workspace: WorkspaceLayout,
    pub documents: HashMap<DocId, OpenDocument>,
    pub tab_models: HashMap<TabId, Arc<Mutex<LiveTabModel>>>,
    pub(super) next_doc_id: u64,

    pub services: Arc<SharedRenderServices>,

    pub citation_store: Arc<Mutex<CitationStore>>,
    store_writer: Sender<StoreWriteOp>,
    pub search_index: Arc<ArcSwap<CitationSearchIndex>>,
    pub(super) _firefox_watcher: Option<FirefoxSyncWatcher>,
    pub(super) pending_bg_favicons: FaviconQueue,
    pub(super) has_pending_bg_favicons: Arc<AtomicBool>,
    pub(super) http_client: reqwest::Client,
    pub(super) favicon_client: reqwest::Client,

    pub(super) cloud_sync: CloudSyncState,
    pub(super) favicon_handles: HashMap<String, image::Handle>,
    pub(super) favicon_fetching: HashSet<String>,
    pub(super) favicon_missing: HashSet<String>,
    pub(super) image_cache: HashMap<String, CachedImage>,
    pub(super) last_images_epoch: u64,
    pub(super) library_filter: LibraryFilter,

    pub theme: PaperTheme,
    pub typo: TypographyConfig,
    pub raster_mode: RasterMode,
    pub focus_dimming: FocusDimmingMode,
    pub typewriter_scroll: bool,
    pub show_status_bar: bool,
    pub keymap_mode: KeymapMode,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
    pub spellcheck_enabled: bool,
    pub ghost_min_chars: u8,

    pub(super) personal_dict: PersonalDictionary,
    pub(super) session_ignore_words: HashSet<String>,
    pub(super) last_spell_revision: u64,
    pub(super) last_search_revision: u64,
    pub(super) last_citation_revision: u64,
    pub(super) doc_map_source: Arc<DocumentMapSource>,
    pub(super) doc_map_key: Option<(DocId, u64, LeftDrawer)>,
    pub(super) doc_map_match_revision: u64,
    pub(super) focused_spell_issue_idx: Option<usize>,
    pub(super) focused_spell_issue: Option<(usize, std::ops::Range<usize>)>,
    pub search: SearchPanelState,

    pub(super) settings_path: Option<PathBuf>,
    pub(super) chrome: ChromeState,
    pub(super) recent_files: Vec<PathBuf>,
    pub(super) document_citations: BTreeMap<PathBuf, DocumentCitationSettings>,
    pub(super) palette_usage: BTreeMap<String, PaletteUsageEntry>,
    pub(super) block_type_usage: BTreeMap<String, PaletteUsageEntry>,
    pub(super) palette_clock_override: Option<u64>,
    pub(super) font_preview_cache: Option<(FontPreviewKey, image::Handle, u32)>,
    pub(super) input: InputState,
    pub(super) words_typed_today: u64,
    pub(super) dragging_tab: Option<DraggedTab>,
    pub(super) hovered_drop: Option<(PaneId, DropZone)>,
    pub(super) hovered_block: Option<(PaneId, VisibleBlockRect)>,
    pub(super) hovered_citation: Option<(PaneId, VisibleCitationRect)>,
    pub(super) hovered_link: Option<(PaneId, String)>,
    pub(super) external_opener: Option<link_ops::ExternalOpener>,
    pub(super) block_drag: Option<BlockDragState>,
    pub(super) insert_picker: Option<InsertPickerState>,
    pub(super) block_menu: Option<BlockMenuState>,
    pub(super) context_menu: Option<ContextMenuState>,
    pub(super) autocomplete: Option<AutocompleteState>,
    pub(super) kill_ring_picker: Option<KillRingPickerState>,
    pub(super) command_palette: Option<palette_view::CommandPaletteState>,
    pub(super) editing_citation: Option<CitationEditorState>,
    pub(super) selection_toolbar: selection_toolbar::SelectionToolbarState,
    pub(super) block_export_menu: Option<block_export::BlockExportMenuState>,
    pub(super) margin_comment_hover: Option<(PaneId, usize)>,
    pub(super) comment_editor: Option<margin_comments::CommentEditorState>,
    pub(super) video_cache: HashMap<String, crate::video_player::LoadedVideo>,
    pub(super) video_players: HashMap<(PaneId, usize), crate::video_player::VideoPlaybackSession>,

    pub(super) bookmarks_query: String,
    pub(super) bookmarks_page: usize,
    pub(super) bookmarks_page_hits: Vec<SearchHit>,
    pub(super) active_prefix: Option<KeyPrefix>,
    pub(super) active_isearch: Option<String>,
    pub(super) status_toast: String,
}

struct RenderServicesInit<'a> {
    index_hub: Arc<DocumentIndexHub>,
    fonts: FontLibrary,
    spell_dict: Arc<SpellDictionary>,
    personal_dict: &'a PersonalDictionary,
    settings: &'a AppSettings,
    initial_typo: &'a TypographyConfig,
    search_index: Arc<ArcSwap<CitationSearchIndex>>,
    store_writer: Sender<StoreWriteOp>,
}

fn build_render_services(init: RenderServicesInit<'_>) -> Arc<SharedRenderServices> {
    let math_engine = init
        .fonts
        .math_font_data
        .as_ref()
        .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
    let conv_fonts = init.fonts.clone();
    let layout_engine = ParagraphLayoutEngine::new(init.fonts);
    let block_cache = Arc::new(UiBlockCache::new());
    let spell_cache = Arc::new(SharedSpellCache::new());
    let spell_worker = Arc::new(SpellWorker::spawn(
        Arc::clone(&init.spell_dict),
        Arc::clone(&spell_cache),
    ));
    spell_worker.set_personal(Arc::new(init.personal_dict.words().clone()));
    spell_worker.set_enabled(init.settings.spellcheck_enabled);

    let search_cache = Arc::new(SharedSearchCache::new());
    let search_worker = Arc::new(SearchWorker::spawn(Arc::clone(&search_cache)));
    let citation_cache = Arc::new(SharedCitationCache::new());
    let doc_usage_tags: Arc<RwLock<HashMap<u64, String>>> = Arc::new(RwLock::new(HashMap::new()));

    let labels_cache = Arc::clone(&citation_cache);
    let labels_provider = Arc::new(move |doc_id: u64| {
        (
            labels_cache.inline_labels_for_doc(doc_id),
            labels_cache.labels_epoch(),
        )
    });
    let height_worker = Arc::new(HeightConvergenceWorker::spawn_subscribed(
        Arc::clone(&block_cache),
        conv_fonts,
        init.index_hub.writeback_sender(),
        clamped_frame_typography(init.initial_typo, 1280.0),
        labels_provider,
    ));

    let hub_for_authors = Arc::downgrade(&init.index_hub);
    let spell_for_authors = Arc::downgrade(&spell_worker);
    let height_for_labels = Arc::downgrade(&height_worker);
    let tags_for_usages = Arc::clone(&doc_usage_tags);
    let writer_for_usages = init.store_writer;
    let citation_worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&citation_cache),
        init.search_index,
        init.index_hub.writeback_sender(),
        CitationDocConfig {
            style: init.settings.citation_style,
            placement: init.settings.placement,
        },
        CitationWorkerHooks {
            on_cited_authors: Some(Arc::new(move |doc_id, authors| {
                if hub_for_authors
                    .upgrade()
                    .is_some_and(|hub| hub.active_doc_id() == doc_id)
                    && let Some(spell) = spell_for_authors.upgrade()
                {
                    spell.set_cited_authors(authors);
                }
            })),
            on_labels_changed: Some(Arc::new(move |doc_id, _epoch| {
                if let Some(height) = height_for_labels.upgrade() {
                    height.notify_labels_changed(doc_id);
                }
            })),
            on_usages_changed: Some(Arc::new(move |doc_id, keys| {
                let doc_tag = tags_for_usages
                    .read()
                    .ok()
                    .and_then(|m| m.get(&doc_id).cloned())
                    .unwrap_or_else(|| format!("doc-{doc_id}"));
                let _ = writer_for_usages.send(StoreWriteOp::RecordDocUsages { doc_tag, keys });
            })),
        },
    ));

    init.index_hub
        .register(Arc::clone(&spell_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub
        .register(Arc::clone(&search_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub
        .register(Arc::clone(&citation_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub
        .register(Arc::clone(&height_worker) as Arc<dyn DocIndexSubscriber>);

    Arc::new(SharedRenderServices {
        index_hub: init.index_hub,
        layout: Mutex::new(layout_engine),
        math: math_engine,
        atlas: SharedGlyphAtlas(Arc::new(Mutex::new(folio_typo::GlyphAtlas::new(
            2048, 2048,
        )))),
        block_cache,
        citation_cache,
        citation_worker,
        height_worker,
        doc_usage_tags,
        image_dimensions: ArcSwap::from_pointee(HashMap::new()),
        observed_scale: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
        spell_dict: init.spell_dict,
        spell_cache,
        spell_worker,
        ghost_min_chars: AtomicU8::new(init.settings.ghost_min_chars),
        search_cache,
        search_worker,
        search_highlights: ArcSwap::from_pointee(SearchHighlightOverlay::default()),
    })
}

struct InitialDocumentBundle {
    workspace: WorkspaceLayout,
    documents: HashMap<DocId, OpenDocument>,
    tab_models: HashMap<TabId, Arc<Mutex<LiveTabModel>>>,
    first_doc_id: DocId,
    first_recent_path: Option<PathBuf>,
    next_doc_id: u64,
}

fn build_initial_document(
    cli_paths: &[PathBuf],
    settings: &AppSettings,
    index_hub: &Arc<DocumentIndexHub>,
) -> InitialDocumentBundle {
    let mut documents = HashMap::new();
    let mut tab_models = HashMap::new();
    let first_doc_id = DocId(1);
    let next_doc_id = 2u64;

    let (first_title, first_buf, first_path) = if let Some(path) = cli_paths.first() {
        let text = fs::read_to_string(path).unwrap_or_else(|_| default_welcome_markdown());
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled.folio")
            .to_owned();
        (
            title,
            load_document_from_text(Some(path), &text),
            Some(path.clone()),
        )
    } else {
        (
            "Welcome.folio".to_owned(),
            DocumentBuffer::from_markdown(&default_welcome_markdown()),
            None,
        )
    };

    let workspace = WorkspaceLayout::new_with_tab(first_doc_id, &first_title);
    let first_tab_id = workspace
        .active_tab_of(workspace.focused_pane)
        .expect("initial tab")
        .tab_id;
    let first_words = first_buf.total_words();
    let first_paragraphs = first_buf.non_empty_block_count();
    let first_headings = if first_buf.block_count() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
        extract_headings(&first_buf)
    } else {
        Vec::new()
    };
    let first_version = first_buf.version();
    let shared_doc = SharedDocument::new(first_doc_id.0, first_buf, Arc::clone(index_hub));

    let first_recent_path = first_path.clone();
    let first_has_custom_cite = first_path
        .as_ref()
        .is_some_and(|p| settings.document_citations.contains_key(p));
    let first_cite_cfg = settings.citation_settings_for_path(first_path.as_deref());
    documents.insert(
        first_doc_id,
        OpenDocument {
            id: first_doc_id,
            path: first_path,
            title: first_title,
            doc: shared_doc.clone(),
            dirty: false,
            word_count: first_words,
            paragraph_count: first_paragraphs,
            headings: first_headings,
            outline_version: first_version,
            collapsed_headings: Arc::new(std::collections::BTreeSet::new()),
            citation_style: first_cite_cfg.citation_style,
            placement: first_cite_cfg.placement,
            has_custom_citation_settings: first_has_custom_cite,
        },
    );
    tab_models.insert(
        first_tab_id,
        Arc::new(Mutex::new(LiveTabModel::new(
            first_doc_id.0,
            shared_doc,
            settings.keymap_mode,
        ))),
    );

    InitialDocumentBundle {
        workspace,
        documents,
        tab_models,
        first_doc_id,
        first_recent_path,
        next_doc_id,
    }
}

impl FolioApp {
    fn boot(fonts: FontLibrary, cli_paths: Vec<PathBuf>) -> (Self, Task<Message>) {
        let spell_dict =
            Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty));
        let personal_dict = PersonalDictionary::load_default();
        let citations_db_path =
            dirs::data_local_dir().map(|d| d.join("folio").join("citations.sqlite"));
        let (app, boot_task) = Self::boot_with_config(FolioBootConfig {
            fonts,
            spell_dict,
            personal_dict,
            cli_paths,
            settings_path: default_settings_path(),
            citations_db_path,
            enable_firefox_watcher: true,
            load_sync_creds: true,
        });
        let capture_task =
            if std::env::var_os("FOLIO_SCREENSHOT_OUT").is_some_and(|v| !v.is_empty()) {
                Task::perform(
                    tokio::time::sleep(std::time::Duration::from_millis(900)),
                    |_| Message::DiagnosticCaptureStage(0),
                )
            } else {
                Task::none()
            };
        (app, Task::batch([boot_task, capture_task]))
    }

    /// Boots `FolioApp` using explicit dependency-injected paths and services (production and
    /// headless PBT share this exact boot path).
    pub fn boot_with_config(cfg: FolioBootConfig) -> (Self, Task<Message>) {
        let FolioBootConfig {
            fonts,
            spell_dict,
            personal_dict,
            cli_paths,
            settings_path,
            citations_db_path,
            enable_firefox_watcher,
            load_sync_creds,
        } = cfg;
        let settings = settings_path
            .as_deref()
            .map(AppSettings::load_from_path)
            .unwrap_or_default();
        let initial_typo = settings.to_typography_config();
        let index_hub = DocumentIndexHub::new();
        let (init, bg) = std::thread::scope(|s| {
            let bg = s.spawn(|| {
                citations_ops::boot_background_services(
                    citations_db_path.as_deref(),
                    enable_firefox_watcher,
                    load_sync_creds,
                )
            });
            let init = build_initial_document(&cli_paths, &settings, &index_hub);
            (init, bg.join().expect("boot background services"))
        });
        let citations_ops::BackgroundBootServices {
            cite,
            sync_creds,
            http_client,
            favicon_client,
        } = bg;

        let services = build_render_services(RenderServicesInit {
            index_hub,
            fonts,
            spell_dict,
            personal_dict: &personal_dict,
            settings: &settings,
            initial_typo: &initial_typo,
            search_index: Arc::clone(&cite.search_index),
            store_writer: cite.store_writer.clone(),
        });

        let initial_focused_pane = init.workspace.focused_pane.0;
        let search_ignores = services.search_worker.ignore_store();
        let mut app = Self {
            workspace: init.workspace,
            documents: init.documents,
            tab_models: init.tab_models,
            next_doc_id: init.next_doc_id,
            services,
            citation_store: cite.citation_store,
            store_writer: cite.store_writer,
            search_index: cite.search_index,
            _firefox_watcher: cite.firefox_watcher,
            pending_bg_favicons: cite.pending_bg_favicons,
            has_pending_bg_favicons: cite.has_pending_bg_favicons,
            http_client,
            favicon_client,
            cloud_sync: CloudSyncState {
                creds: sync_creds,
                pending_fxa: None,
                fxa_redirect_input: String::new(),
                in_flight: false,
            },
            favicon_handles: cite.favicon_handles,
            favicon_fetching: HashSet::new(),
            favicon_missing: HashSet::new(),
            image_cache: HashMap::new(),
            last_images_epoch: 0,
            library_filter: LibraryFilter::All,
            theme: settings.theme,
            typo: initial_typo,
            raster_mode: settings.raster_mode,
            focus_dimming: settings.focus_dimming,
            typewriter_scroll: settings.typewriter_scroll,
            show_status_bar: settings.show_status_bar,
            keymap_mode: settings.keymap_mode,
            citation_style: settings.citation_style,
            placement: settings.placement,
            spellcheck_enabled: settings.spellcheck_enabled,
            ghost_min_chars: settings.ghost_min_chars,
            personal_dict,
            session_ignore_words: HashSet::new(),
            last_spell_revision: 0,
            last_search_revision: 0,
            last_citation_revision: 0,
            doc_map_source: Arc::new(DocumentMapSource::empty()),
            doc_map_key: None,
            doc_map_match_revision: 0,
            focused_spell_issue_idx: None,
            focused_spell_issue: None,
            search: SearchPanelState::with_ignore_store(search_ignores),
            settings_path,
            chrome: ChromeState::from_settings(&settings),
            recent_files: settings.recent_files,
            document_citations: settings.document_citations,
            palette_usage: settings.command_palette_usage,
            block_type_usage: settings.block_type_usage,
            palette_clock_override: None,
            font_preview_cache: None,
            input: InputState {
                focused_editor_pane: Arc::new(AtomicU64::new(initial_focused_pane)),
                shift_held: false,
            },
            words_typed_today: cite.words_typed_today,
            dragging_tab: None,
            hovered_drop: None,
            hovered_block: None,
            hovered_citation: None,
            hovered_link: None,
            external_opener: None,
            block_drag: None,
            insert_picker: None,
            block_menu: None,
            context_menu: None,
            autocomplete: None,
            kill_ring_picker: None,
            command_palette: None,
            editing_citation: None,
            selection_toolbar: selection_toolbar::SelectionToolbarState::default(),
            block_export_menu: None,
            margin_comment_hover: None,
            comment_editor: None,
            video_cache: HashMap::new(),
            video_players: HashMap::new(),
            bookmarks_query: String::new(),
            bookmarks_page: 0,
            bookmarks_page_hits: Vec::new(),
            active_prefix: None,
            active_isearch: None,
            status_toast: String::new(),
        };

        let boot_task = app.finish_boot(init.first_recent_path, init.first_doc_id, cli_paths);
        (app, boot_task)
    }

    fn finish_boot(
        &mut self,
        first_recent_path: Option<PathBuf>,
        first_doc_id: DocId,
        cli_paths: Vec<PathBuf>,
    ) -> Task<Message> {
        if let Some(p) = first_recent_path {
            self.record_recent_file(p);
        }
        let mut boot_tasks = Vec::new();
        let root_pane = self.workspace.focused_pane;
        for extra in cli_paths.into_iter().skip(1) {
            boot_tasks.push(self.open_path_in_pane(root_pane, extra));
        }
        self.register_doc_citation_meta(first_doc_id);
        self.ensure_document_images_loaded(first_doc_id);
        self.activate_active_document_on_hub();
        if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
            boot_tasks.push(self.refresh_bookmarks_drawer_cache());
        }
        self.refresh_active_doc_map();
        if self.cloud_sync.creds.is_some() {
            boot_tasks.push(self.spawn_cloud_sync());
        }
        Task::batch(boot_tasks)
    }

    pub(super) fn is_left_drawer_open(&self, drawer: LeftDrawer) -> bool {
        self.chrome.outline_open && self.chrome.left_drawer_tab == drawer
    }

    pub(super) fn is_right_drawer_open(&self, drawer: RightDrawer) -> bool {
        self.chrome.right_panel_open && self.chrome.right_drawer_tab == drawer
    }

    pub(super) fn refresh_active_outline(&mut self) {
        let mut expected_key = None;
        if let Some(doc_id) = self.active_doc_id()
            && let Some(open) = self.documents.get_mut(&doc_id)
        {
            let ver = open.doc.read(|buf| {
                let ver = buf.version();
                if ver == open.outline_version {
                    return ver;
                }
                open.headings = if buf.block_count() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
                    extract_headings(buf)
                } else {
                    Vec::new()
                };
                open.outline_version = ver;
                ver
            });
            expected_key = Some((doc_id, ver, self.chrome.left_drawer_tab));
        }
        if self.doc_map_key != expected_key {
            self.refresh_active_doc_map();
        }
    }

    pub(super) fn record_recent_file(&mut self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            return;
        }
        self.recent_files.retain(|existing| existing != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
        self.persist_settings();
    }

    pub(super) fn ensure_font_preview_fresh(&mut self) {
        const PREVIEW_W: u32 = 505;
        const PREVIEW_MIN_H: u32 = 136;
        const PREVIEW_SCALE: f32 = 2.0;
        let key = FontPreviewKey::from_state(
            &self.typo,
            self.theme,
            PREVIEW_W,
            PREVIEW_MIN_H,
            PREVIEW_SCALE,
        );
        if self
            .font_preview_cache
            .as_ref()
            .is_some_and(|(k, _, _)| *k == key)
        {
            return;
        }
        if let Ok(mut layout) = self.services.layout.lock() {
            let rendered = render_font_preview_rgba(
                &mut layout,
                &self.typo,
                self.theme,
                FontPreviewViewport {
                    width_logical: PREVIEW_W,
                    height_logical: PREVIEW_MIN_H,
                    scale_factor: PREVIEW_SCALE,
                },
            );
            let handle = image::Handle::from_rgba(rendered.width, rendered.height, rendered.rgba);
            self.font_preview_cache = Some((key, handle, rendered.logical_height));
        }
    }

    pub(super) fn snapshot_settings(&self) -> AppSettings {
        AppSettings {
            version: SETTINGS_SCHEMA_VERSION,
            theme: self.theme,
            article_font: self.typo.article_font,
            font_size_px: self.typo.font_size_px,
            line_height_mult: self.typo.line_height_mult,
            measure_px: self.typo.measure_px,
            alignment: self.typo.alignment,
            opentype: OpenTypeSettings {
                enable_ligatures: self.typo.enable_ligatures,
                enable_hyphenation: self.typo.enable_hyphenation,
                enable_hanging_punctuation: self.typo.enable_hanging_punctuation,
            },
            raster_mode: self.raster_mode,
            focus_dimming: self.focus_dimming,
            typewriter_scroll: self.typewriter_scroll,
            show_status_bar: self.show_status_bar,
            keymap_mode: self.keymap_mode,
            citation_style: self.citation_style,
            placement: self.placement,
            spellcheck_enabled: self.spellcheck_enabled,
            ghost_min_chars: self.ghost_min_chars,
            panels: PanelSettings {
                outline_open: self.chrome.outline_open,
                right_panel_open: self.chrome.right_panel_open,
            },
            left_drawer_tab: self.chrome.left_drawer_tab,
            right_drawer_tab: self.chrome.right_drawer_tab,
            recent_files: self.recent_files.clone(),
            document_citations: self.document_citations.clone(),
            command_palette_usage: self.palette_usage.clone(),
            block_type_usage: self.block_type_usage.clone(),
        }
    }

    pub(super) fn window_outer_radius(&self) -> f32 {
        if self.chrome.window_maximized {
            0.0
        } else {
            10.0
        }
    }

    pub(super) fn window_inner_radius(&self) -> f32 {
        if self.chrome.window_maximized {
            0.0
        } else {
            9.0
        }
    }

    pub(super) fn persist_settings(&self) {
        if let Some(ref path) = self.settings_path {
            let _ = self.snapshot_settings().save_to_path(path);
        }
    }

    fn title(&self) -> String {
        if let Some(doc) = self.active_document() {
            let mark = if doc.dirty { " *" } else { "" };
            format!("{}{mark} · Folio", doc.title)
        } else {
            "Folio".into()
        }
    }

    fn theme(&self) -> Theme {
        self.theme.to_iced_theme()
    }

    /// Read-only shortcut context passed to `GlobalShortcutLayer` in `FolioApp::view()`.
    pub fn shortcut_context(&self) -> ShortcutContext {
        ShortcutContext {
            keymap_mode: self.keymap_mode,
            command_palette_open: self.command_palette.is_some()
                || self.insert_picker.is_some()
                || self.block_menu.is_some(),
            has_dismissable_overlay: self.has_dismissable_overlay(),
            block_menu_open: self.block_menu.as_ref().is_some_and(|m| m.query.is_empty()),
        }
    }

    fn style(&self, theme: &Theme) -> iced::theme::Style {
        iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: theme.palette().text,
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = Vec::new();

        // Poll 30 ms for active search/images, 75 ms for height/spell/favicons, 0 when idle.
        let search_busy = self.services.search_worker.has_pending_work()
            || self.last_search_revision != self.services.search_cache.revision()
            || self.search.replace_all_in_flight.is_some();
        let stale_images = self
            .active_tab_model()
            .and_then(|arc| {
                arc.try_lock()
                    .ok()
                    .map(|t| t.images_layout_epoch != self.last_images_epoch)
            })
            .unwrap_or(false);
        if search_busy || stale_images {
            subs.push(time::every(Duration::from_millis(30)).map(|_| Message::ConvergenceTick));
        } else if self.services.index_hub.has_pending_writebacks()
            || self.services.height_worker.has_pending_work()
            || self.services.spell_worker.has_pending_work()
            || self.services.citation_worker.has_pending_work()
            || self.last_spell_revision != self.services.spell_cache.revision()
            || self.last_citation_revision != self.services.citation_cache.revision()
            || self.has_pending_bg_favicons.load(Ordering::Acquire)
        {
            subs.push(time::every(Duration::from_millis(75)).map(|_| Message::ConvergenceTick));
        }

        // Poll embedded video decoders at ~30 fps only while at least one video is playing.
        if self.has_playing_video() {
            subs.push(
                time::every(Duration::from_millis(33))
                    .map(|_| Message::VideoPlayer(VideoPlayerAction::Tick)),
            );
        }

        // Periodically refresh Firefox Sync Cloud every 10 minutes when connected.
        if self.cloud_sync.creds.is_some() && !self.cloud_sync.in_flight {
            subs.push(time::every(Duration::from_secs(600)).map(|_| Message::TriggerCloudSync));
        }

        // Clear drag state if the mouse button is released outside a valid drop target.
        if self.dragging_tab.is_some() {
            subs.push(event::listen_with(|ev, _status, _id| match ev {
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    Some(Message::TabDragCancel)
                }
                _ => None,
            }));
        }

        Subscription::batch(subs)
    }
}
