//! Folio Iced 0.14 application shell integrating draggable split-pane tabs,
//! direct wgpu `DocumentWidget` panes, WAL-safe Firefox bookmark sync,
//! `[@` fuzzy citation autocomplete, Hayagriva MLA/Chicago live formatting,
//! Document Citations & windowed All Bookmarks drawers, and Emacs kill-ring search.

mod app_state;
mod autosave_ops;
mod block_export;
mod citations_ops;
mod doc_export;
mod doc_signals;
mod document_ops;
mod focus_filter;
mod inspector_view;
mod integrations_ops;
mod link_ops;
mod margin_comments;
mod metadata_ops;
mod motion_ops;
mod overlay_state;
mod overlays;
mod palette_view;
mod publish_view;
pub mod entities_inspector;
pub mod script_autocomplete;
mod search_ops;
mod search_view;
mod selection_toolbar;
pub mod session_timer;
mod settings_integrations_view;
mod settings_view;
mod substack_ops;
mod substack_wizard_view;
mod test_helpers;
mod test_oracles;
mod titlebar;
mod unicode_picker_ops;
mod update;
mod update_actions;
mod update_ops;
mod video_ops;
mod widgets;
pub mod worker_events;
mod workspace_view;

pub use app_state::{
    CitationsUiState, FixAllProgressState, FolioBootConfig, FolioUiSnapshot, HoverState,
    OverlaySnapshot, PaneSnapshot,
};
pub use autosave_ops::{
    PendingCloseAction, STATUS_AUTOSAVE_INDICATOR_ID, SaveAsPickerOverride,
    UNSAVED_CHANGES_DIALOG_ID, UNSAVED_DIALOG_CANCEL_ID, UNSAVED_DIALOG_DISCARD_ID,
    UNSAVED_DIALOG_SAVE_ID, UnsavedChangesDialogState, UnsavedDialogAction, UnsavedDocSummary,
    autosave_deadline_stream_with, remaining_autosave_wait_ms, tab_autosaved_dot_id,
    tab_dirty_dot_id,
};
pub use block_export::{
    BLOCK_EXPORT_DROPDOWN_ID, BLOCK_EXPORT_TRIGGER_ID, BibExportFormat, BlockExportAction,
    BlockExportKind, TableExportFormat,
};
pub use focus_filter::{
    FOCUS_FILTER_BAR_ID, FOCUS_FILTER_CLEAR_ID, FOCUS_FILTER_NEXT_ID, FOCUS_FILTER_PREV_ID,
};
pub use integrations_ops::{
    ATPROTO_2FA_INPUT_ID, ATPROTO_HANDLE_INPUT_ID, ATPROTO_LEGACY_SUBMIT_ID,
    ATPROTO_OAUTH_START_ID, ATPROTO_PASSWORD_INPUT_ID, ATPROTO_SIGNIN_CANCEL_ID,
    ATPROTO_TOGGLE_LEGACY_MODE_ID, AtprotoUiState, IntegrationsAction, PUBLISH_CANCEL_ID,
    PublishRuntimeState,
    PUBLISH_CLOSE_ID, PUBLISH_DESCRIPTION_INPUT_ID, PUBLISH_DIALOG_ID,
    PUBLISH_REFRESH_PUBLICATIONS_ID, PUBLISH_SUBMIT_ID, PUBLISH_TITLE_INPUT_ID,
    PublicationFormatChoice, PublishDialogSnapshot, SETTINGS_ATPROTO_CHECKBOX_ID,
    SETTINGS_ATPROTO_DISCONNECT_ID, SETTINGS_ATPROTO_SIGNIN_ID, SETTINGS_FIREFOX_DISCONNECT_ID,
    SETTINGS_FIREFOX_SIGNIN_ID, SETTINGS_FIREFOX_SYNC_CHECKBOX_ID,
    SETTINGS_LOCAL_CHROME_CHECKBOX_ID, SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
    SETTINGS_NAV_INTEGRATIONS_ID, TITLEBAR_PUBLISH_ID, resolve_atproto_account_path,
    resolve_atproto_client_config, resolve_firefox_sync_path,
    resolve_initial_checked_publications,
};
pub use update_ops::{
    AppUpdateUiState, SETTINGS_AUTO_UPDATE_CHECKBOX_ID, SETTINGS_NAV_UPDATES_ID,
    SETTINGS_UPDATE_CHECK_NOW_ID, SETTINGS_UPDATE_INSTALL_ID, SETTINGS_UPDATE_RESTART_ID,
    STATUS_UPDATE_TRIGGER_ID, UPDATE_POPOVER_CANCEL_ID, UPDATE_POPOVER_ID,
    UPDATE_POPOVER_INSTALL_ID, UPDATE_POPOVER_LATER_ID, UPDATE_POPOVER_OPEN_RELEASE_ID,
    UPDATE_POPOVER_RESTART_ID, UPDATE_POPOVER_SKIP_ID, UpdateAction,
};
pub use substack_ops::{
    PUBLISH_SUBSTACK_NOTICE_ID, SETTINGS_SUBSTACK_ADD_ID, SETTINGS_SUBSTACK_CHECKBOX_ID,
    SETTINGS_SUBSTACK_CONNECT_ID, SETTINGS_SUBSTACK_DISCONNECT_ID, SETTINGS_SUBSTACK_EXTENSION_ID,
    SUBSTACK_ADD_SUBMIT_ID, SUBSTACK_CONNECT_CANCEL_ID, SUBSTACK_DETECT_BROWSER_ID,
    SUBSTACK_NAME_INPUT_ID, SUBSTACK_URL_INPUT_ID, SUBSTACK_WIZARD_BACK_ID,
    SUBSTACK_WIZARD_BROWSER_CHROME_ID, SUBSTACK_WIZARD_BROWSER_GECKO_ID, SUBSTACK_WIZARD_CLOSE_ID,
    SUBSTACK_WIZARD_COPY_PATH_ID, SUBSTACK_WIZARD_DIALOG_ID, SUBSTACK_WIZARD_NEXT_ID,
    SUBSTACK_WIZARD_OPEN_FOLDER_ID, SUBSTACK_WIZARD_SKIP_ID, SUBSTACK_WIZARD_STEP_CONNECT_ID,
    SUBSTACK_WIZARD_STEP_INSTALL_ID, SUBSTACK_WIZARD_STEP_OVERVIEW_ID, SubstackBrowserKind,
    SubstackUiState, SubstackWizardStep, resolve_substack_config_path,
};
pub use margin_comments::{
    BLOCK_MENU_EDIT_ALT_NOTE_ID, BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID,
    BLOCK_MENU_EDIT_OMITTED_NOTE_ID, BLOCK_MENU_EDIT_SYNOPSIS_NOTE_ID,
    BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_FLAG_ALT_ID, BLOCK_MENU_FLAG_CRITIQUE_ID,
    BLOCK_MENU_FLAG_OMITTED_ID, BLOCK_MENU_FLAG_SYNOPSIS_ID, BLOCK_MENU_FLAG_TODO_ID,
    BLOCK_MENU_TOGGLE_ALT_ID, BLOCK_MENU_TOGGLE_CRITIQUE_ID, BLOCK_MENU_TOGGLE_OMITTED_ID,
    BLOCK_MENU_TOGGLE_SYNOPSIS_ID, BLOCK_MENU_TOGGLE_TODO_ID, BlockFlagAction, CommentEditorState,
    MARGIN_ALT_NEXT_ID, MARGIN_ALT_PREV_ID, MARGIN_ALT_SAVE_ID, MARGIN_COMMENT_AUTHOR_ID,
    MARGIN_COMMENT_EDITOR_ID, MARGIN_COMMENT_INPUT_ID, MARGIN_GUTTER_MIN_WIDE_PX,
    MarginCommentPlacement, MarginViewportSlice, VisibleCommentAnchor,
    collect_visible_comment_anchors, compute_margin_comment_placement,
    elevated_comment_card_style, margin_comment_key_binding, resting_comment_card_style,
};
pub use overlays::{
    BLOCK_MENU_DUAL_DIALOGUE_TOGGLE_ID, CONVERT_METADATA_CONFIRM_NO_ID,
    CONVERT_METADATA_CONFIRM_POPUP_ID, CONVERT_METADATA_CONFIRM_YES_ID,
};
pub use crate::render_list::{
    MetadataCardSections, document_metadata_card_height_px, resolve_metadata_card_sections,
};
pub use metadata_ops::{
    METADATA_CARD_ID, METADATA_FIELD_ABSTRACT_ID, METADATA_FIELD_AFFILIATION_ID,
    METADATA_FIELD_AUTHOR_ID, METADATA_FIELD_CONTACT_ID, METADATA_FIELD_CREDIT_ID,
    METADATA_FIELD_DATE_ID, METADATA_FIELD_DRAFT_ID, METADATA_FIELD_EMAIL_ID,
    METADATA_FIELD_KEYWORDS_ID, METADATA_FIELD_ORCID_ID, METADATA_FIELD_SUBTITLE_ID,
    METADATA_FIELD_TITLE_ID, METADATA_FIELD_WEBSITE_ID, METADATA_REFRESH_BUTTON_ID,
    METADATA_TOGGLE_SECONDARY_ID, MetadataAction, infer_document_metadata, local_today_ymd,
};
pub use motion_ops::{SETTINGS_REDUCE_MOTION_ID, TITLEBAR_WORKBENCH_ID};
pub use script_autocomplete::{
    AUTOCOMPLETE_POPUP_ID, AutocompleteTrigger, ScriptAutocompleteCandidate,
    build_script_candidates, detect_active_autocomplete_trigger,
};
pub use entities_inspector::{
    EDIT_ENTITY_ALIASES_INPUT_ID, EDIT_ENTITY_CANCEL_ID, EDIT_ENTITY_CASE_TOGGLE_ID,
    EDIT_ENTITY_CAT_CHAR_ID, EDIT_ENTITY_CAT_CONCEPT_ID, EDIT_ENTITY_CAT_LOC_ID,
    EDIT_ENTITY_CAT_TERM_ID, EDIT_ENTITY_CLEAR_ALL_ID, EDIT_ENTITY_MODAL_ID,
    EDIT_ENTITY_NAME_INPUT_ID, EDIT_ENTITY_SAVE_ID, EDIT_ENTITY_SELECT_ALL_ID,
    ENTITIES_ADD_BTN_ID, ENTITIES_FILTER_ALL_ID, ENTITIES_FILTER_CHARACTERS_ID,
    ENTITIES_FILTER_CONCEPTS_ID, ENTITIES_FILTER_LOCATIONS_ID, ENTITIES_FILTER_TERMS_ID,
    ENTITIES_SCRIPT_TIMING_ID, EditEntityModalState, EntitiesInspectorAction, EntityFilter,
    RIGHT_TAB_ENTITIES_ID,
};
pub use search_ops::{SearchPanelMode, SearchPanelState};
pub use search_view::{SEARCH_BLOCK_SCOPE_TRIGGER_ID, SearchScopeChoice};
pub use selection_toolbar::{
    SELECTION_LINK_BUTTON_ID, SELECTION_LINK_INPUT_ID, SELECTION_TOOLBAR_ID, SelectionFormatAction,
};
pub use session_timer::{
    SESSION_TIMER_CUSTOM_APPLY_ID, SESSION_TIMER_CUSTOM_INPUT_ID, SESSION_TIMER_POPOVER_ID,
    SESSION_TIMER_PRESET_25_ID, SESSION_TIMER_PRESET_45_ID, SESSION_TIMER_RESET_ID,
    SESSION_TIMER_START_PAUSE_ID, SESSION_TIMER_TARGET_CLEAR_ID, SESSION_TIMER_TARGET_INPUT_ID,
    SESSION_TIMER_TARGET_PAGES_ID, SESSION_TIMER_TARGET_WORDS_ID, STATUS_SESSION_TIMER_TRIGGER_ID,
    SessionTarget, SessionTargetKind, SessionTimerAction, SessionTimerSnapshot, TimerMode,
    TimerRunState,
};
pub use settings_view::{
    AlignmentChoice, FocusDimmingChoice, FontChoice, HeadingAlignmentChoice, KeymapChoice,
    PlacementChoice, RasterChoice, StyleChoice, ThemeChoice,
};
pub use video_ops::VideoPlayerAction;
pub use widgets::{ShortcutContext, ShortcutDispatch, map_global_shortcut};
pub use worker_events::{
    CitationIndexPatch, WorkerEvent, WorkerEventStreamHandle, coalesce_worker_events,
    worker_event_stream,
};

use crate::command_palette::PaletteMessage;
use crate::doc_map::VIRTUAL_WINDOW_BLOCK_THRESHOLD;
use crate::doc_widget::{DocumentSignal, LiveTabModel, SharedRenderServices};
use crate::font_preview::{FontPreviewKey, FontPreviewViewport, render_font_preview_rgba};
use crate::render_list::{FocusFilter, SearchHighlightOverlay, UiBlockCache};
use crate::search_worker::{SearchWorker, SharedSearchCache};
use crate::settings::{AppSettings, AuthorField, default_settings_path};
use crate::wgpu_doc::SharedGlyphAtlas;
use crate::workspace::{DocId, DropZone, PaneId, TabId, WorkspaceLayout};
use app_state::{ChromeState, DocMapState, InputState, MediaState, SpellingUiState, TestHooks};
use arc_swap::ArcSwap;
use citations_ops::StoreWriteOp;
use crossbeam_channel::Sender;
use folio_cite::{
    BibliographyPlacement, CitationDocConfig, CitationKind, CitationSearchIndex, CitationStyle,
    CitationWorker, CitationWorkerHooks, LibraryFilter, ManualCitationLink, MetadataUpdate,
    SharedCitationCache,
};
use folio_integrations::firefox_sync::{CloudSyncBatch, FirefoxSyncCredentials, PendingFxAuth};
use folio_core::{
    BlockType, DocIndexSubscriber, DocumentIndexHub, HeadingEntry, KeymapMode, SharedDocument,
    extract_headings,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{
    AlignmentMode, FontLibrary, HeightConvergenceWorker, MathLayoutEngine, ParagraphLayoutEngine,
    TypographyConfig, clamped_frame_typography,
};
use iced::widget::image;
use iced::{Color, Event, Font, Subscription, Task, Theme, event, mouse, time, window};
use overlay_state::{ActiveDrag, ActiveOverlay};
use script_autocomplete::AutocompleteState;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

pub(super) const BOOKMARKS_PAGE_SIZE: usize = 25;

/// Launches the Folio native desktop application.
pub fn run() -> iced::Result {
    let (fonts, needs_bg_linux_fonts) = FontLibrary::load_default_for_app();
    let ui_font_faces = fonts.ui_font_faces();
    let code_font_faces = fonts.code_font_faces();
    let ui_family_static: &'static str = Box::leak(fonts.ui_family.clone().into_boxed_str());
    let code_family_static: &'static str = Box::leak(fonts.code_family.clone().into_boxed_str());
    let cli_paths: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();

    if !ui_font_faces.is_empty() && !code_font_faces.is_empty() {
        crate::kit::register_ui_fonts(ui_family_static, code_family_static);
    }

    let mut app = iced::application(
        move || FolioApp::boot(fonts.clone(), cli_paths.clone(), needs_bg_linux_fonts),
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
    .exit_on_close_request(false)
    .centered();

    if !ui_font_faces.is_empty() {
        for bytes in ui_font_faces {
            let owned = Arc::try_unwrap(bytes).unwrap_or_else(|arc| (*arc).clone());
            app = app.font(Cow::Owned(owned));
        }
        app = app.default_font(Font::with_name(ui_family_static));
    }
    for bytes in code_font_faces {
        let owned = Arc::try_unwrap(bytes).unwrap_or_else(|arc| (*arc).clone());
        app = app.font(Cow::Owned(owned));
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

/// Which tab is active inside the right Sources panel (`Citations`, `Library`, and `Entities`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum RightDrawer {
    #[default]
    DocumentCitations,
    AllBookmarks,
    #[serde(alias = "Script")]
    Entities,
}

/// Submenu expanded alongside the titlebar File dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileMenuSubmenu {
    #[default]
    None,
    Recent,
    Import,
    Export,
}

/// Active category page inside the GNOME-style Settings modal sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Typography,
    Writing,
    Author,
    Citations,
    Integrations,
    Updates,
}

/// Firefox Sync Cloud OAuth credentials, in-flight state, and pending sign-in flow.
pub(super) struct CloudSyncState {
    pub(super) creds_path: Option<PathBuf>,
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

/// Floating block-type inserter popover opened from a hover `+` bar (`insert_at` in `0..=block_count`).
#[derive(Debug, Clone)]
pub(super) struct InsertPickerState {
    pub(super) pane_id: PaneId,
    pub(super) insert_at: usize,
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

/// Cursor-anchored destructive confirmation popup before erasing targeted block(s) into a
/// singleton `DocumentMetadata` block.
#[derive(Debug, Clone)]
pub(super) struct ConvertToMetadataConfirmState {
    pub(super) pane_id: PaneId,
    pub(super) targets: Vec<usize>,
    pub(super) anchor_x: f32,
    pub(super) anchor_y: f32,
    pub(super) selected_yes: bool,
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
    pub(super) kind: folio_spell::SpellIssueKind,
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
    pub base_sha256: Option<String>,
    pub untitled_slot: Option<String>,
    pub title: String,
    pub doc: SharedDocument,
    pub dirty: bool,
    pub autosave_state: folio_core::AutosaveState,
    pub autosave_job_id: u64,
    pub word_count: usize,
    pub paragraph_count: usize,
    pub headings: Vec<HeadingEntry>,
    pub outline_version: u64,
    pub collapsed_headings: Arc<std::collections::BTreeSet<u64>>,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
    pub has_custom_citation_settings: bool,
    pub screenplay_page_breaks: Option<(u64, Arc<folio_typo::ScreenplayPageBreakMap>)>,
    pub sidecar: folio_core::DocumentSidecar,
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
    WindowOpened(window::Id),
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
    SetKeymap(KeymapMode),
    SetSpellcheck(bool),
    SetSmartQuotes(bool),
    SetAutosave(bool),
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
    ConfirmConvertToMetadata,
    CancelConvertToMetadata,
    ToggleConvertToMetadataChoice,
    SubmitConvertToMetadataChoice,
    BlockMenuDuplicate(PaneId, usize),
    BlockMenuDelete(PaneId, usize),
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
    MotionFrame(std::time::Instant),
    FocusVeilTimeout,
    FocusVeilWake,

    // Headless GPU screenshot verification (`FOLIO_SCREENSHOT_OUT`)
    DiagnosticCaptureStage(u8),
    DiagnosticScreenshotReady(window::Screenshot),
}

/// Root Iced application state for Folio.
pub struct FolioApp {
    pub workspace: WorkspaceLayout,
    pub documents: HashMap<DocId, OpenDocument>,
    pub tab_models: HashMap<TabId, LiveTabModel>,
    pub(super) next_doc_id: u64,
    pub services: Arc<SharedRenderServices>,

    pub settings: AppSettings,
    pub typo: TypographyConfig,
    pub(super) settings_path: Option<PathBuf>,
    pub(super) autosave_dir: PathBuf,
    pub(super) sidecar_dir: PathBuf,
    pub(super) autosave_epoch: tokio::time::Instant,
    pub(super) autosave_worker: autosave_ops::AutosaveWorker,

    pub(super) chrome: ChromeState,
    pub(super) overlay: ActiveOverlay,
    pub(super) drag: ActiveDrag,
    pub(super) hover: HoverState,
    pub search: SearchPanelState,
    pub(super) spelling: SpellingUiState,
    pub(super) doc_map: DocMapState,
    pub(super) media: MediaState,
    pub citations_ui: CitationsUiState,
    pub(super) atproto_ui: AtprotoUiState,
    pub(super) substack_ui: SubstackUiState,
    pub(super) publish_runtime: PublishRuntimeState,
    pub(super) app_update: AppUpdateUiState,
    pub(super) entities_inspector: entities_inspector::EntitiesInspectorState,
    pub(super) session_timer: session_timer::SessionTimerState,
    pub(super) input: InputState,
    pub(super) motion: crate::motion::MotionClock,
    pub(super) test_hooks: TestHooks,

    pub(super) words_typed_today: u64,
    pub(super) status_toast: String,

    pub(super) worker_events_tx: UnboundedSender<WorkerEvent>,
    pub(super) worker_events_stream: WorkerEventStreamHandle,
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
    worker_events_tx: UnboundedSender<WorkerEvent>,
}

fn spawn_entity_index_worker(
    worker_events_tx: &UnboundedSender<WorkerEvent>,
) -> (
    Arc<folio_core::SharedEntityIndexCache>,
    Arc<folio_core::EntityIndexWorker>,
) {
    let cache = Arc::new(folio_core::SharedEntityIndexCache::new());
    let worker = Arc::new(folio_core::EntityIndexWorker::spawn(Arc::clone(&cache)));
    let entity_tx = worker_events_tx.clone();
    worker.set_on_published(Arc::new(move |doc_id, revision| {
        let _ = entity_tx.send(WorkerEvent::EntityIndexUpdated { doc_id, revision });
    }));
    (cache, worker)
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
    let (spell_cache, spell_worker) = worker_events::spawn_spell_worker(
        &init.spell_dict,
        init.personal_dict,
        init.settings.spellcheck_enabled,
        &init.worker_events_tx,
    );

    let search_cache = Arc::new(SharedSearchCache::new());
    let search_worker = Arc::new(SearchWorker::spawn(Arc::clone(&search_cache)));
    let search_tx = init.worker_events_tx.clone();
    search_worker.set_on_published(Arc::new(move |revision| {
        let _ = search_tx.send(WorkerEvent::SearchUpdated { revision });
    }));
    let (entity_cache, entity_worker) = spawn_entity_index_worker(&init.worker_events_tx);
    let screenplay_pagination_worker =
        worker_events::spawn_screenplay_pagination_worker(&init.worker_events_tx);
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

    let citation_tx = init.worker_events_tx.clone();
    citation_worker.set_on_published(Arc::new(move |doc_id, labels_changed| {
        let _ = citation_tx.send(WorkerEvent::CitationsUpdated {
            doc_id,
            labels_changed,
        });
    }));

    init.index_hub
        .register(Arc::clone(&spell_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub
        .register(Arc::clone(&search_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub
        .register(Arc::clone(&citation_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub
        .register(Arc::clone(&height_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub
        .register(Arc::clone(&entity_worker) as Arc<dyn DocIndexSubscriber>);
    init.index_hub.register(
        Arc::clone(&screenplay_pagination_worker) as Arc<dyn DocIndexSubscriber>,
    );

    let widget_event_tx = init.worker_events_tx;
    let on_widget_event = RwLock::new(Some(Arc::new(move |ev| {
        let worker_ev = match ev {
            crate::doc_widget::DocumentWidgetEvent::FrameGeometryReady(geom) => {
                WorkerEvent::FrameGeometryReady(geom)
            }
            crate::doc_widget::DocumentWidgetEvent::PaneViewportSized {
                tab_id,
                width,
                height,
            } => WorkerEvent::PaneViewportSized {
                tab_id,
                width,
                height,
            },
        };
        let _ = widget_event_tx.send(worker_ev);
    }) as crate::doc_widget::WidgetEventCallback));

    Arc::new(SharedRenderServices {
        index_hub: init.index_hub,
        layout: Mutex::new(layout_engine),
        math: math_engine,
        atlas: SharedGlyphAtlas(Arc::new(Mutex::new(folio_typo::GlyphAtlas::new(
            2048, 2048,
        )))),
        cpu_doc_cache: Mutex::new(crate::cpu_doc::CpuDocumentCache::default()),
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
        entity_cache,
        entity_worker,
        screenplay_pagination_worker,
        search_highlights: ArcSwap::from_pointee(SearchHighlightOverlay::default()),
        on_widget_event,
    })
}

pub(super) struct InitialDocumentBundle {
    pub(super) workspace: WorkspaceLayout,
    pub(super) documents: HashMap<DocId, OpenDocument>,
    pub(super) tab_models: HashMap<TabId, LiveTabModel>,
    pub(super) first_doc_id: DocId,
    pub(super) first_recent_path: Option<PathBuf>,
    pub(super) initial_toast: String,
    pub(super) next_doc_id: u64,
}

impl FolioApp {
    fn boot(
        fonts: FontLibrary,
        cli_paths: Vec<PathBuf>,
        needs_bg_linux_fonts: bool,
    ) -> (Self, Task<Message>) {
        let spell_dict =
            Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty));
        let personal_dict = PersonalDictionary::load_default();
        let citations_db_path =
            dirs::data_local_dir().map(|d| d.join("folio").join("citations.sqlite"));
        let bg_fonts = needs_bg_linux_fonts.then(|| fonts.clone());
        let (mut app, boot_task) = Self::boot_with_config(FolioBootConfig {
            fonts,
            spell_dict,
            personal_dict,
            cli_paths,
            settings_path: default_settings_path(),
            citations_db_path,
            enable_firefox_watcher: true,
            load_sync_creds: true,
        });
        if let Some(mut bg_fonts) = bg_fonts {
            let tx = app.worker_events_tx.clone();
            let _ = std::thread::Builder::new()
                .name("folio-sys-fonts".into())
                .spawn(move || {
                    bg_fonts.finish_background_linux_system_fonts();
                    let _ = tx.send(WorkerEvent::SystemFontsReady);
                });
        }
        app.set_motion_instant_mode(false);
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
        let (worker_events_tx, worker_events_stream) = worker_events::channel();
        let wb_tx = worker_events_tx.clone();
        index_hub.set_on_writeback(Arc::new(move || {
            let _ = wb_tx.send(WorkerEvent::WritebackReady);
        }));
        let autosave_dir = autosave_ops::resolve_autosave_dir(settings_path.as_deref());
        let sidecar_dir = autosave_ops::resolve_sidecar_dir(settings_path.as_deref());
        let boot_int = integrations_ops::resolve_boot_integration_paths(
            settings_path.as_deref(),
            load_sync_creds,
        );
        let bg_events_tx = worker_events_tx.clone();
        let (init, bg) = std::thread::scope(|s| {
            let bg = s.spawn(|| {
                let opts = boot_int.background_options(
                    citations_db_path.as_deref(),
                    enable_firefox_watcher && settings.integrations.local_firefox_archive_enabled,
                    enable_firefox_watcher && settings.integrations.local_chrome_archive_enabled,
                );
                citations_ops::boot_background_services(opts, bg_events_tx)
            });
            let init = autosave_ops::build_initial_documents_with_recovery(
                &cli_paths,
                &settings,
                &index_hub,
                &autosave_dir,
                &sidecar_dir,
            );
            (init, bg.join().expect("boot background services"))
        });
        let citations_ops::BackgroundBootServices {
            cite,
            sync_creds,
            atproto_session,
            substack_config,
            http_client,
            favicon_client,
        } = bg;
        let firefox_sync_path = boot_int.firefox_sync_path;
        let atproto_account_path = boot_int.atproto_account_path;
        let substack_config_path = boot_int.substack_config_path;

        let services = build_render_services(RenderServicesInit {
            index_hub,
            fonts,
            spell_dict,
            personal_dict: &personal_dict,
            settings: &settings,
            initial_typo: &initial_typo,
            search_index: Arc::clone(&cite.search_index),
            store_writer: cite.store_writer.clone(),
            worker_events_tx: worker_events_tx.clone(),
        });

        let initial_focused_pane = init.workspace.focused_pane.0;
        let search_ignores = services.search_worker.ignore_store();
        let autosave_worker = autosave_ops::AutosaveWorker::spawn(worker_events_tx.clone());
        let initial_motion = motion_ops::initial_motion_clock(&settings, &init.workspace);
        let mut app = Self {
            workspace: init.workspace,
            documents: init.documents,
            tab_models: init.tab_models,
            next_doc_id: init.next_doc_id,
            services,
            settings,
            typo: initial_typo,
            settings_path,
            autosave_dir,
            sidecar_dir,
            autosave_epoch: tokio::time::Instant::now(),
            autosave_worker,
            chrome: ChromeState::default(),
            overlay: ActiveOverlay::None,
            drag: ActiveDrag::None,
            hover: HoverState::default(),
            search: SearchPanelState::with_ignore_store(search_ignores),
            spelling: SpellingUiState {
                personal_dict,
                session_ignore_words: HashSet::new(),
                focused_issue_idx: None,
                focused_issue: None,
                fix_all_in_flight: None,
            },
            doc_map: DocMapState::default(),
            media: MediaState::default(),
            citations_ui: CitationsUiState {
                store: cite.citation_store,
                store_writer: cite.store_writer,
                search_index: cite.search_index,
                firefox_watcher: cite.firefox_watcher,
                allow_firefox_watcher: enable_firefox_watcher,
                http_client,
                favicon_client,
                cloud_sync: CloudSyncState {
                    creds_path: firefox_sync_path,
                    creds: sync_creds,
                    pending_fxa: None,
                    fxa_redirect_input: String::new(),
                    in_flight: false,
                },
                favicon_handles: cite.favicon_handles,
                favicon_fetching: HashSet::new(),
                favicon_missing: HashSet::new(),
                library_filter: LibraryFilter::All,
                bookmarks_query: String::new(),
                bookmarks_page: 0,
                bookmarks_page_hits: Vec::new(),
            },
            atproto_ui: AtprotoUiState::new(atproto_account_path, atproto_session),
            substack_ui: SubstackUiState::new(substack_config_path, substack_config),
            publish_runtime: PublishRuntimeState::default(),
            app_update: AppUpdateUiState::from_boot(load_sync_creds),
            entities_inspector: entities_inspector::EntitiesInspectorState::default(),
            session_timer: session_timer::SessionTimerState::default(),
            input: InputState {
                focused_editor_pane: Arc::new(AtomicU64::new(initial_focused_pane)),
                shift_held: false,
                active_prefix: None,
                active_isearch: None,
            },
            motion: initial_motion,
            test_hooks: TestHooks::default(),
            words_typed_today: cite.words_typed_today,
            status_toast: init.initial_toast,
            worker_events_tx,
            worker_events_stream,
        };
        app.check_state_invariants();

        let boot_task = app.finish_boot(
            init.first_recent_path,
            init.first_doc_id,
            cli_paths,
            load_sync_creds,
        );
        (app, boot_task)
    }

    fn finish_boot(
        &mut self,
        first_recent_path: Option<PathBuf>,
        first_doc_id: DocId,
        cli_paths: Vec<PathBuf>,
        auto_sync_on_boot: bool,
    ) -> Task<Message> {
        if let Some(p) = first_recent_path {
            self.record_recent_file(p);
        }
        let mut boot_tasks = vec![Self::query_initial_window_scale_task()];
        let root_pane = self.workspace.focused_pane;
        for extra in cli_paths.into_iter().skip(1) {
            boot_tasks.push(self.open_path_in_pane(root_pane, extra));
        }
        let initial_doc_ids: Vec<DocId> = self.documents.keys().copied().collect();
        for doc_id in initial_doc_ids {
            self.register_doc_citation_meta(doc_id);
            self.record_doc_script_baseline(doc_id);
            self.ensure_document_images_loaded(doc_id);
        }
        let _ = first_doc_id;
        self.activate_active_document_on_hub();
        if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
            boot_tasks.push(self.refresh_bookmarks_drawer_cache());
        }
        self.refresh_active_doc_map();
        self.sync_metadata_abstract_editors();
        if auto_sync_on_boot
            && self.citations_ui.cloud_sync.creds.is_some()
            && self.settings.integrations.firefox_sync_enabled
        {
            boot_tasks.push(self.spawn_cloud_sync());
        }
        if auto_sync_on_boot && self.app_update.should_auto_check(&self.settings) {
            boot_tasks.push(Task::perform(
                async {
                    tokio::time::sleep(Duration::from_secs(
                        update_ops::AUTO_UPDATE_STARTUP_DELAY_SECS,
                    ))
                    .await;
                },
                |_| Message::Update(UpdateAction::AutoCheckTick),
            ));
        }
        Task::batch(boot_tasks)
    }

    /// Recomputes `self.typo` from the single-authority `self.settings`.
    pub(super) fn sync_typography_from_settings(&mut self) {
        self.typo = self.settings.to_typography_config();
        debug_assert_eq!(self.typo, self.settings.to_typography_config());
    }

    /// Verifies core state invariants on `FolioApp` (invoked on boot, typography sync, and tests).
    pub fn check_state_invariants(&self) {
        debug_assert_eq!(self.typo, self.settings.to_typography_config());
    }

    /// Returns the active background spell `Fix All` progress state, if any.
    pub fn spell_fix_all_in_flight(&self) -> Option<FixAllProgressState> {
        self.spelling.fix_all_in_flight
    }

    /// Returns the currently focused spelling issue index, if any.
    pub fn focused_spelling_issue_idx(&self) -> Option<usize> {
        self.spelling.focused_issue_idx
    }

    /// Returns `true` while the cursor-anchored `ConfirmConvertToMetadata` popup is open.
    pub fn is_confirm_convert_to_metadata_open(&self) -> bool {
        self.overlay.is_confirm_convert_to_metadata()
    }

    /// Returns whether `Yes` (`true`) or `No` (`false`) is highlighted in the open
    /// `ConfirmConvertToMetadata` popup, or `None` when the popup is closed.
    pub fn confirm_convert_to_metadata_selected_yes(&self) -> Option<bool> {
        self.overlay
            .as_confirm_convert_to_metadata()
            .map(|s| s.selected_yes)
    }

    pub(super) fn is_left_drawer_open(&self, drawer: LeftDrawer) -> bool {
        self.settings.panels.outline_open && self.settings.left_drawer_tab == drawer
    }

    pub(super) fn is_right_drawer_open(&self, drawer: RightDrawer) -> bool {
        self.settings.panels.right_panel_open && self.settings.right_drawer_tab == drawer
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
            expected_key = Some((doc_id, ver, self.settings.left_drawer_tab));
        }
        if self.doc_map.key != expected_key {
            self.refresh_active_doc_map();
        }
    }

    pub(super) fn record_recent_file(&mut self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            return;
        }
        self.settings.record_recent_file(path);
        self.persist_settings();
    }

    pub(super) fn ensure_font_preview_fresh(&mut self) {
        const PREVIEW_W: u32 = 505;
        const PREVIEW_MIN_H: u32 = 136;
        const PREVIEW_SCALE: f32 = 2.0;
        let key = FontPreviewKey::from_state(
            &self.typo,
            self.settings.theme,
            PREVIEW_W,
            PREVIEW_MIN_H,
            PREVIEW_SCALE,
        );
        if self
            .media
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
                self.settings.theme,
                FontPreviewViewport {
                    width_logical: PREVIEW_W,
                    height_logical: PREVIEW_MIN_H,
                    scale_factor: PREVIEW_SCALE,
                },
            );
            let handle = image::Handle::from_rgba(rendered.width, rendered.height, rendered.rgba);
            self.media.font_preview_cache = Some((key, handle, rendered.logical_height));
        }
    }

    pub(super) fn snapshot_settings(&self) -> AppSettings {
        self.settings.clone()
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
            let _ = self.settings.save_to_path(path);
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
        self.settings.theme.to_iced_theme()
    }

    /// Read-only shortcut context passed to `GlobalShortcutLayer` in `FolioApp::view()`.
    pub fn shortcut_context(&self) -> ShortcutContext {
        ShortcutContext {
            keymap_mode: self.settings.keymap_mode,
            command_palette_open: self.overlay.is_palette_like_open(),
            has_dismissable_overlay: self.has_dismissable_overlay(),
            block_menu_open: self.overlay.is_empty_block_menu(),
        }
    }

    fn style(&self, theme: &Theme) -> iced::theme::Style {
        iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: theme.palette().text,
        }
    }

    /// Returns `true` when worker-polling timers are active (always `false`; workers push typed
    /// `WorkerEvent`s through `Subscription::run_with`).
    pub fn has_worker_polling_timers(&self) -> bool {
        false
    }

    /// Returns a clone of the `WorkerEvent` sender for tests and background push producers.
    pub fn worker_event_sender(&self) -> UnboundedSender<WorkerEvent> {
        self.worker_events_tx.clone()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![Subscription::run_with(
            self.worker_events_stream.clone(),
            worker_events::worker_event_stream,
        )];

        // Intercept OS window close requests so modified documents open the unified `Save?` dialog.
        subs.push(window::close_requests().map(|_| Message::RequestQuit));

        // Schedule one exact one-shot sleep for the earliest pending autosave deadline
        // across all live open documents (0 wakeups during typing bursts, 0% idle CPU).
        if let Some(deadline_ms) = self.earliest_autosave_deadline_ms() {
            subs.push(Subscription::run_with(
                autosave_ops::AutosaveDeadlineKey {
                    epoch: self.autosave_epoch,
                    deadline_ms,
                },
                autosave_ops::autosave_deadline_stream,
            ));
        }

        // Tick the quiet Session Timer once per second strictly while running (0% idle CPU).
        if self.session_timer.is_ticking() {
            subs.push(time::every(Duration::from_secs(1)).map(|_| Message::SessionTimerTick));
        }
        self.push_motion_subscriptions(&mut subs);

        // Poll embedded video decoders at ~30 fps only while at least one video is playing.
        if self.has_playing_video() {
            subs.push(
                time::every(Duration::from_millis(33))
                    .map(|_| Message::VideoPlayer(VideoPlayerAction::Tick)),
            );
        }

        // Periodically refresh Firefox Sync Cloud every 10 minutes when connected and enabled.
        if self.citations_ui.cloud_sync.creds.is_some()
            && self.settings.integrations.firefox_sync_enabled
            && !self.citations_ui.cloud_sync.in_flight
        {
            subs.push(time::every(Duration::from_secs(600)).map(|_| Message::TriggerCloudSync));
        }

        // Quietly watch GitHub Releases every 6 hours (ETag/304) only on Linux AppImage builds.
        if self.app_update.should_auto_check(&self.settings) {
            subs.push(
                time::every(Duration::from_secs(
                    update_ops::AUTO_UPDATE_CHECK_INTERVAL_SECS,
                ))
                .map(|_| Message::Update(UpdateAction::AutoCheckTick)),
            );
        }

        // Accept OS file drops and observe window open / DPI scale-factor changes for GPU and CPU.
        subs.push(event::listen_with(|ev, _status, id| match ev {
            Event::Window(window::Event::FileDropped(path)) => Some(Message::FileDropped(path)),
            Event::Window(window::Event::Opened { .. }) => Some(Message::WindowOpened(id)),
            Event::Window(window::Event::Rescaled(scale)) => {
                Some(Message::WindowScaleFactorObserved(scale))
            }
            _ => None,
        }));

        // Clear drag state if the mouse button is released outside a valid drop target.
        if self.drag.is_tab() {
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
