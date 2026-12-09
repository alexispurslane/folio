//! Folio Iced 0.14 application shell integrating draggable split-pane tabs,
//! direct wgpu `DocumentWidget` panes, WAL-safe Firefox bookmark sync,
//! `[@` fuzzy citation autocomplete, Hayagriva MLA/Chicago live formatting,
//! Document Citations & windowed All Bookmarks drawers, and Emacs kill-ring search.

use crate::doc_widget::{
    DocumentSignal, DocumentWidget, LiveTabModel, SharedRenderServices, UnclampedPin,
};
use crate::font_preview::{FontPreviewKey, render_font_preview_handle};
use crate::icons;
use crate::render_list::{
    DocumentFrameParams, FocusDimmingMode, PreparedDocumentFrame, SpellFrameParams, UiBlockCache,
    VisibleBlockRect, VisibleCitationRect, VisibleImageRect, build_document_frame,
    citation_popup_rect, compute_image_display_rect, resolve_gripper_target,
};
use crate::settings::{
    AppSettings, DocumentCitationSettings, MAX_RECENT_FILES, default_settings_path,
};
use crate::spell_minimap::{SpellingMinimap, focused_issue_minimap_y};
use crate::theme::PaperTheme;
use crate::wgpu_doc::SharedGlyphAtlas;
use crate::workspace::{
    DocId, DropZone, PaneId, PaneNode, PaneRect, SplitAxis, TabId, WorkspaceLayout,
};
use arc_swap::ArcSwap;
use crossbeam_channel::{Sender, unbounded};
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationKind, CitationSearchIndex, CitationStore,
    CitationStyle, CloudSyncBatch, FirefoxSyncCredentials, FirefoxSyncWatcher,
    FormattedDocumentCitations, LibraryFilter, ManualCitationLink, MetadataUpdate, PendingFxAuth,
    SearchHit, SyncEndpoints, discover_firefox_profiles, exchange_code_for_credentials,
    export_bibtex, export_csl_json, export_hayagriva_yaml, export_html, export_markdown,
    fetch_citation_metadata, fetch_domain_favicon, format_document_citations, normalize_domain,
    parse_manual_citation_url, revoke_refresh_token, sync_cloud_collections,
};
use folio_core::{
    BlockData, BlockType, CitationOccurrence, CitationTrigger, CommandEffect, DocPos,
    DocumentBuffer, EditorCommand, HeadingEntry, KeyPrefix, KeymapMode, extract_document_citations,
    extract_headings, reconcile_bibliography, resolve_citation_label,
};
use folio_spell::{
    CheckContext, PersonalDictionary, SharedSpellCache, SpellDictionary, SpellWorker,
};
use folio_typo::{
    AlignmentMode, ArticleFont, ConvergenceJob, ConvergenceScope, FontLibrary,
    HeightConvergenceWorker, MathLayoutEngine, ParagraphLayoutEngine, RasterMode, Rect,
    TypographyConfig, clamped_frame_typography,
};
use iced::clipboard;
use iced::widget::{
    Id, button, checkbox, column, container, image, mouse_area, opaque, operation, pick_list, pin,
    radio, row, rule, scrollable, space, stack, text, text_input,
};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Font, Length, Padding, Shadow,
    Subscription, Task, Theme, Vector, event, keyboard, mouse, time, window,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const BOOKMARKS_PAGE_SIZE: usize = 25;

type FaviconQueue = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// Asynchronous fire-and-forget SQLite persistence operations executed off the UI thread so
/// typing, block creation, citation editing, and scrolling never lock SQLite on the UI thread.
enum StoreWriteOp {
    AddWords(u64),
    InsertManualCitation(Box<BookmarkCitation>),
    RecordDocUsages {
        doc_tag: String,
        keys: Vec<String>,
    },
    UpdateMetadata {
        cite_key: String,
        patch: Box<MetadataUpdate>,
    },
    UpsertFavicon {
        domain: String,
        png_bytes: Vec<u8>,
    },
}

fn spawn_store_writer(
    store: Arc<Mutex<CitationStore>>,
    search_index: Arc<ArcSwap<CitationSearchIndex>>,
) -> Sender<StoreWriteOp> {
    let (tx, rx) = unbounded::<StoreWriteOp>();
    let _ = thread::Builder::new()
        .name("folio-store-writer".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut words_batch = 0u64;
                let mut manual_citations: Vec<Box<BookmarkCitation>> = Vec::new();
                let mut usage_batches: HashMap<String, Vec<String>> = HashMap::new();
                let mut meta_updates: Vec<(String, Box<MetadataUpdate>)> = Vec::new();
                let mut favicons: Vec<(String, Vec<u8>)> = Vec::new();

                let mut enqueue = |op: StoreWriteOp| match op {
                    StoreWriteOp::AddWords(d) => words_batch = words_batch.saturating_add(d),
                    StoreWriteOp::InsertManualCitation(rec) => manual_citations.push(rec),
                    StoreWriteOp::RecordDocUsages { doc_tag, keys } => {
                        usage_batches.insert(doc_tag, keys);
                    }
                    StoreWriteOp::UpdateMetadata { cite_key, patch } => {
                        meta_updates.push((cite_key, patch));
                    }
                    StoreWriteOp::UpsertFavicon { domain, png_bytes } => {
                        favicons.push((domain, png_bytes));
                    }
                };
                enqueue(first);
                while let Ok(more) = rx.try_recv() {
                    enqueue(more);
                }

                if let Ok(mut guard) = store.lock() {
                    if words_batch > 0 {
                        let _ = guard.add_words_typed_today(words_batch);
                    }
                    // Persist newly added manual citations first so metadata patches and
                    // document usage backlinks in the same batch always find the inserted row.
                    for rec in manual_citations {
                        let _ = guard.upsert_manual_citation(&rec);
                    }
                    if !favicons.is_empty() {
                        let _ = guard.upsert_domain_favicons(&favicons);
                    }
                    for (cite_key, patch) in meta_updates {
                        let _ = guard.update_metadata(&cite_key, &patch);
                    }
                    for (doc_tag, keys) in &usage_batches {
                        let _ = guard.record_document_citations(doc_tag, keys);
                    }
                }

                // Patch `used_in_docs` tags inside the lock-free search index off the UI thread.
                if !usage_batches.is_empty() {
                    let mut snap = (**search_index.load()).clone();
                    for (doc_tag, keys) in usage_batches {
                        let key_set: HashSet<String> = keys.into_iter().collect();
                        snap = snap.with_updated_doc_usages(&doc_tag, &key_set);
                    }
                    search_index.store(Arc::new(snap));
                }
            }
        });
    tx
}

/// Pure keyboard event mapper shared by `FolioApp::subscription()` and headless UI simulators.
pub fn map_global_keyboard_event(
    ev: Event,
    _status: event::Status,
    _id: window::Id,
) -> Option<Message> {
    match ev {
        Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
            Some(Message::ShiftHeldChanged(mods.shift()))
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Shift),
            ..
        }) => Some(Message::ShiftHeldChanged(true)),
        Event::Keyboard(keyboard::Event::KeyReleased {
            key: keyboard::Key::Named(keyboard::key::Named::Shift),
            ..
        }) => Some(Message::ShiftHeldChanged(false)),
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modified_key,
            physical_key,
            text,
            ..
        }) if matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape))
            || matches!(
                modified_key,
                keyboard::Key::Named(keyboard::key::Named::Escape)
            )
            || matches!(
                physical_key,
                keyboard::key::Physical::Code(keyboard::key::Code::Escape)
            )
            || matches!(key, keyboard::Key::Character(ref c) if c.as_str() == "\u{1b}")
            || text.as_deref() == Some("\u{1b}") =>
        {
            Some(Message::DismissOverlay)
        }
        _ => None,
    }
}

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
    pub outline_open: bool,
    pub right_panel_open: bool,
    pub right_drawer_tab: RightDrawer,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub file_menu_open: bool,
    pub file_menu_sub: FileMenuSubmenu,
    pub recent_files: Vec<PathBuf>,
    pub is_dragging_tab: bool,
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
    .subscription(FolioApp::subscription)
    .window_size((1380.0, 900.0))
    .decorations(false)
    .centered();

    if let Some(bytes) = ui_font_bytes {
        app = app
            .font(Cow::Owned((*bytes).clone()))
            .default_font(Font::with_name(ui_family_static));
    }

    app.run()
}

/// Which tab is active inside the right Inspector panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RightDrawer {
    DocumentCitations,
    AllBookmarks,
    Spelling,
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

/// Active tab drag state while dragging a tab pill across panes or drop zones.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DraggedTab {
    from_pane: PaneId,
    from_tab_idx: usize,
    title: String,
}

/// Homologous presentation data for one row in the `[@` autocomplete popup, shared by both
/// newly typed/pasted links and pre-existing library entries so layout, spacing, and copy stay
/// identical.
struct AutocompleteRowSpec<'a> {
    domain: &'a str,
    title: &'a str,
    cite_key: &'a str,
    source_tag: &'static str,
    note: Option<String>,
    badge: Option<&'static str>,
}

/// One-step manual URL/DOI option surfaced at index 0 inside `[@` autocomplete when the user
/// pastes or types a link not yet in the citation database.
#[derive(Debug, Clone)]
struct ManualAutocompleteEntry {
    link: ManualCitationLink,
    preview_cite_key: String,
}

/// Active `[@` fuzzy citation autocomplete popup state.
#[derive(Debug, Clone)]
struct AutocompleteState {
    pane_id: PaneId,
    trigger: CitationTrigger,
    caret_rect: Rect,
    manual_link: Option<ManualAutocompleteEntry>,
    hits: Vec<SearchHit>,
    exact_url_match: bool,
    selected: usize,
}

impl AutocompleteState {
    fn manual_offset(&self) -> usize {
        usize::from(self.manual_link.is_some())
    }

    fn total_items(&self) -> usize {
        self.manual_offset() + self.hits.len()
    }
}

/// Active floating Emacs kill-ring fuzzy picker (`C-c y` or `M-y` outside yank chain).
#[derive(Debug, Clone)]
struct KillRingPickerState {
    pane_id: PaneId,
    query: String,
}

/// Active Notion-style left-gripper drag state for block reordering.
#[derive(Debug, Clone)]
struct BlockDragState {
    pane_id: PaneId,
    from_block: usize,
    anchor_x: f32,
    anchor_y: f32,
    start_window_y: f32,
    moved: bool,
    drop_idx: usize,
    drop_indicator_y: Option<f32>,
}

/// Floating block-type inserter popover opened from the hover `+` bar below a block.
#[derive(Debug, Clone)]
struct InsertPickerState {
    pane_id: PaneId,
    after_block: usize,
    x: f32,
    y: f32,
}

/// Floating block action menu opened by clicking (without dragging) a block's left gripper.
#[derive(Debug, Clone)]
struct BlockMenuState {
    pane_id: PaneId,
    block_idx: usize,
    x: f32,
    y: f32,
}

/// Decoded handle and natural dimensions cached for a document Image block path.
struct CachedImage {
    handle: image::Handle,
    width: u32,
    height: u32,
}

/// Spelling context captured when the user right-clicks a red-underlined word.
#[derive(Debug, Clone)]
struct ContextSpellHit {
    block: usize,
    raw_range: std::ops::Range<usize>,
    word: String,
    suggestions: Vec<String>,
}

/// Floating right-click editor context menu.
#[derive(Debug, Clone)]
struct ContextMenuState {
    pane_id: PaneId,
    x: f32,
    y: f32,
    has_selection: bool,
    spell_hit: Option<ContextSpellHit>,
}

/// Centered modal editor state for editing a stored citation's full scholarly metadata.
#[derive(Debug, Clone)]
struct CitationEditorState {
    cite_key: String,
    url: String,
    title: String,
    authors: String,
    date: String,
    accessed_at: String,
    entry_type: CitationKind,
    container_title: String,
    publisher: String,
    volume: String,
    issue: String,
    pages: String,
    doi: String,
    enriching: bool,
}

/// One open Markdown document shared across any tabs/panes viewing it.
pub struct OpenDocument {
    pub id: DocId,
    pub path: Option<PathBuf>,
    pub title: String,
    pub doc: Arc<Mutex<DocumentBuffer>>,
    pub dirty: bool,
    pub word_count: usize,
    pub paragraph_count: usize,
    pub citations: Vec<CitationOccurrence>,
    pub formatted: FormattedDocumentCitations,
    pub headings: Vec<HeadingEntry>,
    pub outline_version: u64,
    pub citation_job_seq: u64,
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

/// Wrapper types implementing `Display` cleanly for Iced `pick_list` controls.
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
    SetKeymap(KeymapMode),
    SetSpellcheck(bool),
    ToggleChrome,
    StepFontSize(f32),
    StepLineHeight(f32),
    StepMeasure(f32),

    // Left Outline, right Inspector, and tabbed Settings modal
    ToggleOutline,
    ToggleRightPanel,
    SelectRightDrawer(RightDrawer),
    ToggleDrawer(RightDrawer),
    ToggleSettings,
    SelectSettingsTab(SettingsTab),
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
    ReplaceImageBlock(PaneId, usize),
    BlockGripperPress(PaneId, usize, f32, f32),
    BlockDragMove(f32),
    BlockDragRelease,
    ShiftHeldChanged(bool),
    DeleteSelectedBlocks,
    BlockMenuConvert(PaneId, usize, BlockType),
    BlockMenuDuplicate(PaneId, usize),
    BlockMenuDelete(PaneId, usize),

    // Floating right-click context menu
    ContextCut,
    ContextCopy,
    ContextPaste,
    ContextPasteReady(Option<String>),
    ContextSelectAll,
    ContextUndo,
    ContextRedo,
    ContextInsertCitation,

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
    CitationsFormatted {
        doc_id: DocId,
        seq: u64,
        occs: Vec<CitationOccurrence>,
        formatted: FormattedDocumentCitations,
    },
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
}

/// Root Iced application state for Folio.
pub struct FolioApp {
    pub workspace: WorkspaceLayout,
    pub documents: HashMap<DocId, OpenDocument>,
    pub tab_models: HashMap<TabId, Arc<Mutex<LiveTabModel>>>,
    next_doc_id: u64,

    pub services: Arc<SharedRenderServices>,
    height_worker: HeightConvergenceWorker,

    pub citation_store: Arc<Mutex<CitationStore>>,
    store_writer: Sender<StoreWriteOp>,
    pub search_index: Arc<ArcSwap<CitationSearchIndex>>,
    _firefox_watcher: Option<FirefoxSyncWatcher>,
    pending_bg_favicons: FaviconQueue,
    has_pending_bg_favicons: Arc<AtomicBool>,
    http_client: reqwest::Client,
    favicon_client: reqwest::Client,

    sync_creds: Option<FirefoxSyncCredentials>,
    pending_fxa: Option<PendingFxAuth>,
    fxa_redirect_input: String,
    cloud_sync_in_flight: bool,
    favicon_handles: HashMap<String, image::Handle>,
    favicon_fetching: HashSet<String>,
    favicon_missing: HashSet<String>,
    image_cache: HashMap<String, CachedImage>,
    last_images_epoch: u64,
    library_filter: LibraryFilter,

    pub theme: PaperTheme,
    pub typo: TypographyConfig,
    pub raster_mode: RasterMode,
    pub focus_dimming: FocusDimmingMode,
    pub typewriter_scroll: bool,
    pub keymap_mode: KeymapMode,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
    pub spellcheck_enabled: bool,

    personal_dict: PersonalDictionary,
    session_ignore_words: HashSet<String>,
    last_spell_revision: u64,
    focused_spell_issue_idx: Option<usize>,
    focused_spell_issue: Option<(usize, std::ops::Range<usize>)>,

    settings_path: Option<PathBuf>,
    outline_open: bool,
    right_panel_open: bool,
    right_drawer_tab: RightDrawer,
    recent_files: Vec<PathBuf>,
    document_citations: BTreeMap<PathBuf, DocumentCitationSettings>,
    window_maximized: bool,
    file_menu_open: bool,
    file_menu_sub: FileMenuSubmenu,
    settings_open: bool,
    settings_tab: SettingsTab,
    font_preview_cache: Option<(FontPreviewKey, image::Handle)>,
    editor_has_focus: bool,
    words_typed_today: u64,
    dragging_tab: Option<DraggedTab>,
    hovered_drop: Option<(PaneId, DropZone)>,
    hovered_block: Option<(PaneId, VisibleBlockRect)>,
    hovered_citation: Option<(PaneId, VisibleCitationRect)>,
    block_drag: Option<BlockDragState>,
    insert_picker: Option<InsertPickerState>,
    block_menu: Option<BlockMenuState>,
    shift_held: bool,
    context_menu: Option<ContextMenuState>,
    autocomplete: Option<AutocompleteState>,
    kill_ring_picker: Option<KillRingPickerState>,
    editing_citation: Option<CitationEditorState>,

    bookmarks_query: String,
    bookmarks_page: usize,
    bookmarks_page_hits: Vec<SearchHit>,
    active_prefix: Option<KeyPrefix>,
    active_isearch: Option<String>,
    status_toast: String,
}

impl FolioApp {
    fn boot(fonts: FontLibrary, cli_paths: Vec<PathBuf>) -> (Self, Task<Message>) {
        let spell_dict =
            Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty));
        let personal_dict = PersonalDictionary::load_default();
        let citations_db_path =
            dirs::data_local_dir().map(|d| d.join("folio").join("citations.sqlite"));
        Self::boot_with_config(FolioBootConfig {
            fonts,
            spell_dict,
            personal_dict,
            cli_paths,
            settings_path: default_settings_path(),
            citations_db_path,
            enable_firefox_watcher: true,
            load_sync_creds: true,
        })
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
        let math_engine = fonts
            .math_font_data
            .as_ref()
            .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
        let conv_fonts = fonts.clone();
        let layout_engine = ParagraphLayoutEngine::new(fonts);
        let block_cache = Arc::new(UiBlockCache::new());
        let spell_cache = Arc::new(SharedSpellCache::new());
        let spell_worker = SpellWorker::spawn(Arc::clone(&spell_dict), Arc::clone(&spell_cache));
        let initial_personal = Arc::new(personal_dict.words().clone());
        let services = Arc::new(SharedRenderServices {
            layout: Mutex::new(layout_engine),
            math: math_engine,
            atlas: SharedGlyphAtlas(Arc::new(Mutex::new(folio_typo::GlyphAtlas::new(
                2048, 2048,
            )))),
            block_cache: Arc::clone(&block_cache),
            inline_citation_labels: ArcSwap::from_pointee(HashMap::new()),
            labels_epoch: AtomicU64::new(0),
            image_dimensions: ArcSwap::from_pointee(HashMap::new()),
            observed_scale: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
            spell_dict,
            spell_cache,
            spell_worker,
            spell_dict_epoch: AtomicU64::new(1),
            spell_personal: ArcSwap::new(initial_personal),
            spell_ignore: ArcSwap::from_pointee(HashSet::new()),
            spell_cited_authors: ArcSwap::from_pointee(HashSet::new()),
        });

        let height_worker =
            HeightConvergenceWorker::spawn_with_cache_and_fonts(block_cache, conv_fonts);

        // Open persistent local SQLite citation store (falling back to in-memory cleanly).
        let store = citations_db_path
            .as_deref()
            .and_then(|p| CitationStore::open(p).ok())
            .unwrap_or_else(|| {
                CitationStore::open_in_memory().expect("in-memory SQLite store must initialize")
            });
        let initial_entries = store.list_all_with_usage().unwrap_or_default();
        let initial_favicons = store.load_all_favicons().unwrap_or_default();
        let words_typed_today = store.words_typed_today().unwrap_or(0);
        let citation_store = Arc::new(Mutex::new(store));
        let search_index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
            initial_entries,
        )));
        let store_writer =
            spawn_store_writer(Arc::clone(&citation_store), Arc::clone(&search_index));
        let pending_bg_favicons: FaviconQueue = Arc::new(Mutex::new(Vec::new()));
        let has_pending_bg_favicons = Arc::new(AtomicBool::new(false));

        let favicon_handles: HashMap<String, image::Handle> = initial_favicons
            .into_iter()
            .map(|(dom, bytes)| (dom, image::Handle::from_bytes(bytes)))
            .collect();

        // Spawn WAL-safe local Firefox/Zen watcher (bookmarks + filtered history + favicons).
        let profiles = if enable_firefox_watcher {
            discover_firefox_profiles()
        } else {
            Vec::new()
        };
        let firefox_watcher = if !profiles.is_empty() {
            let store_bg = Arc::clone(&citation_store);
            let idx_bg = Arc::clone(&search_index);
            let fav_bg = Arc::clone(&pending_bg_favicons);
            let fav_flag = Arc::clone(&has_pending_bg_favicons);
            Some(FirefoxSyncWatcher::spawn_full(
                profiles,
                move |raw_bookmarks, raw_history, raw_favicons| {
                    if let Ok(mut guard) = store_bg.lock() {
                        let mut changed = false;
                        if !raw_bookmarks.is_empty()
                            && guard.upsert_firefox_bookmarks(&raw_bookmarks).is_ok()
                        {
                            changed = true;
                        }
                        if !raw_history.is_empty()
                            && guard.upsert_history_entries(&raw_history).is_ok()
                        {
                            changed = true;
                        }
                        if !raw_favicons.is_empty() {
                            let _ = guard.upsert_domain_favicons(&raw_favicons);
                            if let Ok(mut q) = fav_bg.lock() {
                                q.extend(raw_favicons);
                                fav_flag.store(true, Ordering::Release);
                            }
                        }
                        if changed && let Ok(all) = guard.list_all_with_usage() {
                            idx_bg.store(Arc::new(CitationSearchIndex::build(all)));
                        }
                    }
                },
            ))
        } else {
            None
        };

        let sync_creds = if load_sync_creds {
            FirefoxSyncCredentials::default_path()
                .and_then(|p| FirefoxSyncCredentials::load(&p).ok().flatten())
        } else {
            None
        };

        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let favicon_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        // Create initial document(s) from CLI args or the built-in welcome draft.
        let mut documents = HashMap::new();
        let mut tab_models = HashMap::new();
        let mut next_doc_id = 1u64;

        let (first_doc_id, first_title, first_buf, first_path) =
            if let Some(path) = cli_paths.first() {
                let text = fs::read_to_string(path).unwrap_or_else(|_| default_welcome_markdown());
                let title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Untitled.folio")
                    .to_owned();
                let id = DocId(next_doc_id);
                next_doc_id += 1;
                (
                    id,
                    title,
                    load_document_from_text(Some(path), &text),
                    Some(path.clone()),
                )
            } else {
                let id = DocId(next_doc_id);
                next_doc_id += 1;
                (
                    id,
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
        let first_headings = extract_headings(&first_buf);
        let first_version = first_buf.version();
        let first_cites = extract_document_citations(&first_buf);
        let first_arc = Arc::new(Mutex::new(first_buf));

        height_worker.submit_job(ConvergenceJob {
            snapshot: first_arc.lock().expect("doc lock").snapshot(),
            config: clamped_frame_typography(&initial_typo, 1280.0),
            citation_labels: services.citation_labels_for_doc(first_doc_id.0),
            labels_epoch: services.labels_epoch.load(Ordering::Relaxed),
            scope: ConvergenceScope::OnlyUnmeasured,
        });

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
                doc: Arc::clone(&first_arc),
                dirty: false,
                word_count: first_words,
                paragraph_count: first_paragraphs,
                citations: first_cites,
                formatted: FormattedDocumentCitations::default(),
                headings: first_headings,
                outline_version: first_version,
                citation_job_seq: 0,
                citation_style: first_cite_cfg.citation_style,
                placement: first_cite_cfg.placement,
                has_custom_citation_settings: first_has_custom_cite,
            },
        );
        tab_models.insert(
            first_tab_id,
            Arc::new(Mutex::new(LiveTabModel::new(
                first_doc_id.0,
                first_arc,
                settings.keymap_mode,
            ))),
        );

        let mut app = Self {
            workspace,
            documents,
            tab_models,
            next_doc_id,
            services,
            height_worker,
            citation_store,
            store_writer,
            search_index,
            _firefox_watcher: firefox_watcher,
            pending_bg_favicons,
            has_pending_bg_favicons,
            http_client,
            favicon_client,
            sync_creds,
            pending_fxa: None,
            fxa_redirect_input: String::new(),
            cloud_sync_in_flight: false,
            favicon_handles,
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
            keymap_mode: settings.keymap_mode,
            citation_style: settings.citation_style,
            placement: settings.placement,
            spellcheck_enabled: settings.spellcheck_enabled,
            personal_dict,
            session_ignore_words: HashSet::new(),
            last_spell_revision: 0,
            focused_spell_issue_idx: None,
            focused_spell_issue: None,
            settings_path,
            outline_open: settings.outline_open,
            right_panel_open: settings.right_panel_open,
            right_drawer_tab: settings.right_drawer_tab,
            recent_files: settings.recent_files,
            document_citations: settings.document_citations,
            window_maximized: false,
            file_menu_open: false,
            file_menu_sub: FileMenuSubmenu::None,
            settings_open: false,
            settings_tab: SettingsTab::Typography,
            font_preview_cache: None,
            editor_has_focus: true,
            words_typed_today,
            dragging_tab: None,
            hovered_drop: None,
            hovered_block: None,
            hovered_citation: None,
            block_drag: None,
            insert_picker: None,
            block_menu: None,
            shift_held: false,
            context_menu: None,
            autocomplete: None,
            kill_ring_picker: None,
            editing_citation: None,
            bookmarks_query: String::new(),
            bookmarks_page: 0,
            bookmarks_page_hits: Vec::new(),
            active_prefix: None,
            active_isearch: None,
            status_toast: String::new(),
        };

        // Record CLI-opened file in Open Recent and open any additional CLI paths as tabs.
        if let Some(p) = first_recent_path {
            app.record_recent_file(p);
        }
        let mut boot_tasks = Vec::new();
        let root_pane = app.workspace.focused_pane;
        for extra in cli_paths.into_iter().skip(1) {
            boot_tasks.push(app.open_path_in_pane(root_pane, extra));
        }

        app.ensure_document_images_loaded(first_doc_id);
        app.resubmit_active_spell_job();
        boot_tasks.push(app.refresh_document_citations(first_doc_id, true));
        if app.is_right_drawer_open(RightDrawer::AllBookmarks) {
            boot_tasks.push(app.refresh_bookmarks_drawer_cache());
        }
        if app.sync_creds.is_some() {
            boot_tasks.push(app.spawn_cloud_sync());
        }
        (app, Task::batch(boot_tasks))
    }

    fn is_right_drawer_open(&self, drawer: RightDrawer) -> bool {
        self.right_panel_open && self.right_drawer_tab == drawer
    }

    fn refresh_active_outline(&mut self) {
        if let Some(doc_id) = self.active_doc_id()
            && let Some(open) = self.documents.get_mut(&doc_id)
            && let Ok(buf) = open.doc.lock()
        {
            let ver = buf.version();
            if ver != open.outline_version || open.headings.is_empty() {
                open.headings = extract_headings(&buf);
                open.outline_version = ver;
            }
        }
    }

    fn record_recent_file(&mut self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            return;
        }
        self.recent_files.retain(|existing| existing != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
        self.persist_settings();
    }

    fn ensure_font_preview_fresh(&mut self) {
        const PREVIEW_W: u32 = 506;
        const PREVIEW_H: u32 = 142;
        const PREVIEW_SCALE: f32 = 2.0;
        let key =
            FontPreviewKey::from_state(&self.typo, self.theme, PREVIEW_W, PREVIEW_H, PREVIEW_SCALE);
        if self
            .font_preview_cache
            .as_ref()
            .is_some_and(|(k, _)| *k == key)
        {
            return;
        }
        if let Ok(mut layout) = self.services.layout.lock() {
            let handle = render_font_preview_handle(
                &mut layout,
                &self.typo,
                self.theme,
                PREVIEW_W,
                PREVIEW_H,
                PREVIEW_SCALE,
            );
            self.font_preview_cache = Some((key, handle));
        }
    }

    fn snapshot_settings(&self) -> AppSettings {
        AppSettings {
            theme: self.theme,
            article_font: self.typo.article_font,
            /* ~ changed by cargo-mutants ~ */
            line_height_mult: self.typo.line_height_mult,
            measure_px: self.typo.measure_px,
            alignment: self.typo.alignment,
            enable_ligatures: self.typo.enable_ligatures,
            enable_hyphenation: self.typo.enable_hyphenation,
            enable_hanging_punctuation: self.typo.enable_hanging_punctuation,
            raster_mode: self.raster_mode,
            focus_dimming: self.focus_dimming,
            typewriter_scroll: self.typewriter_scroll,
            keymap_mode: self.keymap_mode,
            citation_style: self.citation_style,
            placement: self.placement,
            spellcheck_enabled: self.spellcheck_enabled,
            outline_open: self.outline_open,
            right_panel_open: self.right_panel_open,
            right_drawer_tab: self.right_drawer_tab,
            recent_files: self.recent_files.clone(),
            document_citations: self.document_citations.clone(),
            ..AppSettings::default()
        }
    }

    fn persist_settings(&self) {
        if let Some(ref path) = self.settings_path {
            let _ = self.snapshot_settings().save_to_path(path);
        }
    }

    /// Opens `path` as a new tab in the currently focused pane (headless helper matching File -> Open).
    pub fn open_file_in_focused_pane(&mut self, path: PathBuf) -> Task<Message> {
        let pane = self.workspace.focused_pane;
        self.open_path_in_pane(pane, path)
    }

    /// Writes the active document directly to `path` without opening an OS file dialog.
    pub fn save_active_document_to_path(&mut self, path: PathBuf) -> Result<(), String> {
        let Some(doc_id) = self.active_doc_id() else {
            return Err("no active document".into());
        };
        self.ensure_citations_formatted_sync(doc_id);
        self.write_document_to_path(doc_id, path)
    }

    /// Appends `snippet` to the last prose paragraph of the active document (creating a prose
    /// block after a heading-only untitled draft) and routes `DocumentSignal::DocumentMutated`.
    pub fn insert_text_in_active_pane(&mut self, snippet: &str) {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let (doc_id, doc_arc, cursor) = {
            let Ok(tab) = tab_arc.lock() else {
                return;
            };
            (tab.doc_id, Arc::clone(&tab.doc), tab.session.cursor)
        };
        let (new_cursor, version, word_count, block_count) = if let Ok(mut buf) = doc_arc.lock() {
            let out = if let Some(para_idx) = (0..buf.block_count())
                .rev()
                .find(|&i| matches!(buf.block(i).data, BlockData::Text { .. }))
            {
                let end = DocPos::new(para_idx, buf.block(para_idx).data.editable_len());
                buf.replace_range(end..end, snippet, end)
            } else {
                let end_idx = buf.block_count();
                buf.insert_block(
                    end_idx,
                    BlockData::Text {
                        text: snippet.trim_start().into(),
                    },
                    cursor,
                )
            };
            (
                out.new_cursor,
                out.version,
                buf.total_words(),
                buf.non_empty_block_count(),
            )
        } else {
            return;
        };
        if let Ok(mut tab) = tab_arc.lock() {
            tab.session.cursor = new_cursor;
        }
        let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
            pane_id: pane_id.0,
            doc_id,
            version,
            word_count,
            block_count,
        }));
        self.resubmit_active_spell_job();
    }

    /// Appends a typed Markdown heading block to the active document and routes
    /// `DocumentSignal::DocumentMutated`.
    pub fn append_heading_in_active_pane(&mut self, level: u8, title: &str) {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let (doc_id, doc_arc, cursor) = {
            let Ok(tab) = tab_arc.lock() else {
                return;
            };
            (tab.doc_id, Arc::clone(&tab.doc), tab.session.cursor)
        };
        let (new_cursor, version, word_count, block_count) = if let Ok(mut buf) = doc_arc.lock() {
            let end_idx = buf.block_count();
            let out = buf.insert_block(
                end_idx,
                BlockData::Heading {
                    level: level.clamp(1, 6),
                    text: title.into(),
                },
                cursor,
            );
            (
                out.new_cursor,
                out.version,
                buf.total_words(),
                buf.non_empty_block_count(),
            )
        } else {
            return;
        };
        if let Ok(mut tab) = tab_arc.lock() {
            tab.session.cursor = new_cursor;
        }
        let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
            pane_id: pane_id.0,
            doc_id,
            version,
            word_count,
            block_count,
        }));
        self.resubmit_active_spell_job();
    }

    /// Inserts `snippet` at `(block_idx, byte_offset)` inside the active document and routes
    /// `DocumentSignal::DocumentMutated` identically to live typing.
    pub fn type_in_block_at(&mut self, block_idx: usize, byte_offset: usize, snippet: &str) {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let (doc_id, doc_arc) = {
            let Ok(tab) = tab_arc.lock() else {
                return;
            };
            (tab.doc_id, Arc::clone(&tab.doc))
        };
        let (new_cursor, version, word_count, block_count) = if let Ok(mut buf) = doc_arc.lock() {
            if block_idx >= buf.block_count()
                || matches!(
                    buf.block(block_idx).data,
                    BlockData::Divider
                        | BlockData::Table { .. }
                        | BlockData::Image { .. }
                        | BlockData::BibliographyEntry { .. }
                )
            {
                return;
            }
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            let out = buf.replace_range(pos..pos, snippet, pos);
            (
                out.new_cursor,
                out.version,
                buf.total_words(),
                buf.non_empty_block_count(),
            )
        } else {
            return;
        };
        if let Ok(mut tab) = tab_arc.lock() {
            tab.session.cursor = new_cursor;
        }
        let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
            pane_id: pane_id.0,
            doc_id,
            version,
            word_count,
            block_count,
        }));
        self.resubmit_active_spell_job();
    }

    /// Invokes `DocumentBuffer::smart_enter` at `(block_idx, byte_offset)` in the active document
    /// and routes `DocumentSignal::DocumentMutated` identically to pressing Enter in the editor.
    pub fn press_enter_at(&mut self, block_idx: usize, byte_offset: usize) {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let (doc_id, doc_arc) = {
            let Ok(tab) = tab_arc.lock() else {
                return;
            };
            (tab.doc_id, Arc::clone(&tab.doc))
        };
        let (new_cursor, version, word_count, block_count) = if let Ok(mut buf) = doc_arc.lock() {
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            let out = buf.smart_enter(pos, None);
            (
                out.new_cursor,
                out.version,
                buf.total_words(),
                buf.non_empty_block_count(),
            )
        } else {
            return;
        };
        if let Ok(mut tab) = tab_arc.lock() {
            tab.session.cursor = new_cursor;
            tab.session.clear_selection();
        }
        let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
            pane_id: pane_id.0,
            doc_id,
            version,
            word_count,
            block_count,
        }));
        self.resubmit_active_spell_job();
    }

    /// Invokes `DocumentBuffer::smart_backspace` at `(block_idx, byte_offset)` in the active
    /// document and routes `DocumentSignal::DocumentMutated` identically to pressing Backspace.
    pub fn press_backspace_at(&mut self, block_idx: usize, byte_offset: usize) {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let (doc_id, doc_arc) = {
            let Ok(tab) = tab_arc.lock() else {
                return;
            };
            (tab.doc_id, Arc::clone(&tab.doc))
        };
        let (mutated, new_cursor, version, word_count, block_count) =
            if let Ok(mut buf) = doc_arc.lock() {
                let prev_ver = buf.version();
                let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
                let out = buf.smart_backspace(pos, None);
                (
                    buf.version() != prev_ver,
                    out.new_cursor,
                    out.version,
                    buf.total_words(),
                    buf.non_empty_block_count(),
                )
            } else {
                return;
            };
        if let Ok(mut tab) = tab_arc.lock() {
            tab.session.cursor = new_cursor;
            tab.session.clear_selection();
        }
        if mutated {
            let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
                pane_id: pane_id.0,
                doc_id,
                version,
                word_count,
                block_count,
            }));
            self.resubmit_active_spell_job();
        }
    }

    /// Reorders block `from` to index `to` in the active document through the same path as
    /// gripper drag-and-drop (`DocumentBuffer::move_block` + `mark_document_dirty` + citations).
    pub fn move_block_in_active_pane(&mut self, from: usize, to: usize) {
        let Some(tab_entry) = self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .cloned()
        else {
            return;
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return;
        };
        let mut moved = false;
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                let prev_ver = doc.version();
                let cur = tab.session.cursor;
                let out = doc.move_block(from, to, cur);
                if doc.version() != prev_ver {
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.selected_blocks.clear();
                    moved = true;
                }
            }
        }
        if moved {
            self.hovered_block = None;
            self.mark_document_dirty(tab_entry.doc_id);
            let _ = self.refresh_document_citations(tab_entry.doc_id, false);
        }
    }

    /// Deterministically waits for the active spellcheck pass to finish (zero real sleeps)
    /// and pumps `ConvergenceTick`.
    pub fn flush_background_workers_sync(&mut self) {
        for _ in 0..50_000 {
            if !self.services.spell_worker.has_pending_work() {
                break;
            }
            thread::yield_now();
        }
        let _ = self.update(Message::ConvergenceTick);
    }

    /// Renders `pane_id` through the real shared `UiBlockCache`, `SharedSpellCache`, and
    /// `inline_citation_labels`, returning the prepared frame for differential cache checking.
    pub fn render_pane_frame(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<PreparedDocumentFrame> {
        let active_entry = self.workspace.active_tab_of(pane_id)?;
        let tab_arc = self.tab_models.get(&active_entry.tab_id)?;
        let tab = tab_arc.lock().ok()?;
        let mut doc = tab.doc.lock().ok()?;
        let mut layout_engine = self.services.layout.lock().ok()?;
        let mut atlas = self.services.atlas.0.lock().ok()?;
        let labels = self.services.citation_labels_for_doc(tab.doc_id);
        let labels_epoch = self.services.labels_epoch.load(Ordering::Relaxed);
        let is_focused = self.workspace.focused_pane == pane_id;
        let params = DocumentFrameParams {
            viewport_width: viewport_w.max(1.0),
            viewport_height: viewport_h.max(1.0),
            scroll_y: tab.scroll_y,
            scale_factor: 1.0,
            theme: self.theme,
            typo: self.typo.clone(),
            raster_mode: self.raster_mode,
            focus_dimming: self.focus_dimming,
            typewriter_scroll: self.typewriter_scroll,
            ime_preedit: None,
            show_caret: is_focused && self.editor_has_focus,
            drop_indicator_y: None,
            dragging_block: None,
            selected_blocks: tab.selected_blocks.clone(),
            image_dimensions: HashMap::new(),
            labels_epoch,
            spell: SpellFrameParams {
                cache: Some(Arc::clone(&self.services.spell_cache)),
                dict_epoch: self.services.spell_dict_epoch.load(Ordering::Acquire),
                enabled: self.spellcheck_enabled,
                focused_issue: is_focused
                    .then(|| self.focused_spell_issue.clone())
                    .flatten(),
                active_ghost: None,
            },
        };
        Some(build_document_frame(
            &mut doc,
            &tab.session,
            &mut layout_engine,
            self.services.math.as_ref(),
            &mut atlas,
            &self.services.block_cache,
            &params,
            |items| resolve_citation_label(items, &labels),
        ))
    }

    /// Renders `pane_id` twice on identical copies of its `DocumentBuffer`: once through the real
    /// shared `UiBlockCache` + `GlyphAtlas`, and once through a fresh uncached `UiBlockCache` +
    /// `GlyphAtlas`. Any cross-document generation collision or stale cached quad immediately
    /// causes `(cached, uncached)` to diverge!
    pub fn render_pane_cached_vs_uncached(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<(PreparedDocumentFrame, PreparedDocumentFrame)> {
        let active_entry = self.workspace.active_tab_of(pane_id)?;
        let tab_arc = self.tab_models.get(&active_entry.tab_id)?;
        let tab = tab_arc.lock().ok()?;
        let mut doc = tab.doc.lock().ok()?;
        let mut layout_engine = self.services.layout.lock().ok()?;
        let mut atlas = self.services.atlas.0.lock().ok()?;
        let labels = self.services.citation_labels_for_doc(tab.doc_id);
        let labels_epoch = self.services.labels_epoch.load(Ordering::Relaxed);
        let is_focused = self.workspace.focused_pane == pane_id;
        let params = DocumentFrameParams {
            viewport_width: viewport_w.max(1.0),
            viewport_height: viewport_h.max(1.0),
            scroll_y: tab.scroll_y,
            scale_factor: 1.0,
            theme: self.theme,
            typo: self.typo.clone(),
            raster_mode: self.raster_mode,
            focus_dimming: self.focus_dimming,
            typewriter_scroll: self.typewriter_scroll,
            ime_preedit: None,
            show_caret: is_focused && self.editor_has_focus,
            drop_indicator_y: None,
            dragging_block: None,
            selected_blocks: tab.selected_blocks.clone(),
            image_dimensions: HashMap::new(),
            labels_epoch,
            spell: SpellFrameParams {
                cache: Some(Arc::clone(&self.services.spell_cache)),
                dict_epoch: self.services.spell_dict_epoch.load(Ordering::Acquire),
                enabled: self.spellcheck_enabled,
                focused_issue: is_focused
                    .then(|| self.focused_spell_issue.clone())
                    .flatten(),
                active_ghost: None,
            },
        };

        // Pass 1: warm the shared UiBlockCache and settle height estimates on the live buffer.
        let _ = build_document_frame(
            &mut doc,
            &tab.session,
            &mut layout_engine,
            self.services.math.as_ref(),
            &mut atlas,
            &self.services.block_cache,
            &params,
            |items| resolve_citation_label(items, &labels),
        );

        // Pass 2 & 3: compare shared-cache render vs brand-new uncached render on IDENTICAL
        // DocumentBuffer snapshots so height-estimate drift in lookahead blocks cannot create
        // false divergence while any real cache bug diverges immediately.
        let mut doc_cached = doc.clone();
        let mut doc_uncached = doc.clone();
        let cached = build_document_frame(
            &mut doc_cached,
            &tab.session,
            &mut layout_engine,
            self.services.math.as_ref(),
            &mut atlas,
            &self.services.block_cache,
            &params,
            |items| resolve_citation_label(items, &labels),
        );
        let mut fresh_atlas = folio_typo::GlyphAtlas::new(2048, 2048);
        let fresh_cache = UiBlockCache::new();
        let uncached = build_document_frame(
            &mut doc_uncached,
            &tab.session,
            &mut layout_engine,
            self.services.math.as_ref(),
            &mut fresh_atlas,
            &fresh_cache,
            &params,
            |items| resolve_citation_label(items, &labels),
        );
        Some((cached, uncached))
    }

    /// Captures a read-only snapshot of observable UI state for stateful model-checking tests.
    pub fn inspect_ui_state(&self) -> FolioUiSnapshot {
        let panes = self
            .workspace
            .pane_rects()
            .into_iter()
            .map(|(pid, rect)| {
                let tabs = self
                    .workspace
                    .tabs_of(pid)
                    .unwrap_or(&[])
                    .iter()
                    .map(|t| (t.title.clone(), t.dirty))
                    .collect();
                let active_tab = self.workspace.active_tab_index_of(pid).unwrap_or(0);
                PaneSnapshot {
                    pane_id: pid,
                    rect,
                    tabs,
                    active_tab,
                }
            })
            .collect();
        let active_doc = self.active_document();
        let active_doc_blocks = active_doc
            .and_then(|d| d.doc.lock().ok())
            .map(|buf| {
                (0..buf.block_count())
                    .map(|i| {
                        let data = &buf.block(i).data;
                        (data.block_type(), data.editable_text().into_owned())
                    })
                    .collect()
            })
            .unwrap_or_default();
        FolioUiSnapshot {
            panes,
            focused_pane: self.workspace.focused_pane,
            is_single_pane: self.workspace.is_single_pane(),
            active_doc_id: active_doc.map(|d| d.id),
            active_doc_title: active_doc.map(|d| d.title.clone()),
            active_doc_path: active_doc.and_then(|d| d.path.clone()),
            active_doc_dirty: active_doc.is_some_and(|d| d.dirty),
            active_doc_blocks,
            active_doc_word_count: active_doc.map_or(0, |d| d.word_count),
            active_doc_paragraph_count: active_doc.map_or(0, |d| d.paragraph_count),
            active_scroll_percent: self
                .active_tab_model()
                .and_then(|arc| arc.lock().ok().map(|t| t.progress_percent()))
                .unwrap_or(0),
            words_typed_today: self.words_typed_today,
            active_doc_citation_style: active_doc.map(|d| d.citation_style),
            active_doc_placement: active_doc.map(|d| d.placement),
            active_doc_has_custom_citations: active_doc
                .is_some_and(|d| d.has_custom_citation_settings),
            active_doc_headings: active_doc
                .map(|d| {
                    d.headings
                        .iter()
                        .map(|h| (h.level, h.title.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            default_citation_style: self.citation_style,
            default_placement: self.placement,
            outline_open: self.outline_open,
            right_panel_open: self.right_panel_open,
            right_drawer_tab: self.right_drawer_tab,
            settings_open: self.settings_open,
            settings_tab: self.settings_tab,
            file_menu_open: self.file_menu_open,
            file_menu_sub: self.file_menu_sub,
            recent_files: self.recent_files.clone(),
            is_dragging_tab: self.dragging_tab.is_some(),
            spell_issue_count: if self.spellcheck_enabled {
                self.services.spell_cache.doc_issues().len()
            } else {
                0
            },
            spell_issues: if self.spellcheck_enabled {
                self.services
                    .spell_cache
                    .doc_issues()
                    .iter()
                    .map(|i| (i.block, i.raw_range.clone(), i.word.clone()))
                    .collect()
            } else {
                Vec::new()
            },
            status_toast: self.status_toast.clone(),
            persisted_settings: self.snapshot_settings(),
        }
    }

    /// Returns the fresh independent headings extracted directly from the active document buffer.
    pub fn recompute_active_headings(&self) -> Vec<(u8, String)> {
        self.active_document()
            .and_then(|d| d.doc.lock().ok())
            .map(|buf| {
                extract_headings(&buf)
                    .into_iter()
                    .map(|h| (h.level, h.title))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Recomputes every `(block_idx, raw_range, word)` spelling issue directly from the active
    /// `DocumentBuffer`, bypassing `SharedSpellCache`, as an independent differential oracle.
    pub fn recompute_active_spell_issues(&self) -> Vec<(usize, std::ops::Range<usize>, String)> {
        if !self.spellcheck_enabled || self.services.spell_dict.is_empty() {
            return Vec::new();
        }
        let Some(open) = self.active_document() else {
            return Vec::new();
        };
        let Ok(buf) = open.doc.lock() else {
            return Vec::new();
        };
        let personal = self.services.spell_personal.load();
        let ignore = self.services.spell_ignore.load();
        let authors = self.services.spell_cited_authors.load();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        let mut out = Vec::new();
        for idx in 0..buf.block_count() {
            let (spans, _) = folio_spell::check_block_spelling(
                &buf.block(idx).data,
                &self.services.spell_dict,
                &ctx,
            );
            for sp in spans {
                out.push((idx, sp.raw_range, sp.word));
            }
        }
        out
    }

    /// Runs `WorkspaceLayout::check_invariants()`, verifies `tab_models` matches live workspace
    /// tabs 1-to-1, and checks every open `DocumentBuffer`'s and `UiBlockCache`'s invariants.
    pub fn check_internal_invariants(&self) {
        self.workspace.check_invariants();
        let live_tabs: HashSet<TabId> = self
            .workspace
            .pane_ids()
            .into_iter()
            .flat_map(|pid| {
                self.workspace
                    .tabs_of(pid)
                    .unwrap_or(&[])
                    .iter()
                    .map(|t| t.tab_id)
            })
            .collect();
        assert_eq!(
            self.tab_models.len(),
            live_tabs.len(),
            "tab_models map leaked or missed tabs relative to workspace"
        );
        for tid in &live_tabs {
            assert!(
                self.tab_models.contains_key(tid),
                "workspace tab {tid:?} missing LiveTabModel"
            );
        }
        for open in self.documents.values() {
            if let Ok(buf) = open.doc.lock() {
                buf.check_invariants();
            }
        }
        self.services.block_cache.check_invariants();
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

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = Vec::new();

        // Only poll for background height convergence, spellcheck, or favicon batches while work
        // is actually in flight so idle reading and steady-state scrolling consume zero wakeups.
        if self.height_worker.has_pending_work()
            || self.services.spell_worker.has_pending_work()
            || self.last_spell_revision != self.services.spell_cache.revision()
            || self.has_pending_bg_favicons.load(Ordering::Acquire)
        {
            subs.push(time::every(Duration::from_millis(75)).map(|_| Message::ConvergenceTick));
        }

        // Periodically refresh Firefox Sync Cloud every 10 minutes when connected.
        if self.sync_creds.is_some() && !self.cloud_sync_in_flight {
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

        // Track Shift modifier state and handle Escape dismissal via one always-on keyboard
        // subscription so opening/closing modals never races dynamic subscription activation.
        subs.push(event::listen_with(map_global_keyboard_event));

        // Allow immediate Backspace/Delete on selected blocks while the Block Action Menu is open.
        if self.block_menu.is_some() {
            subs.push(event::listen_with(|ev, _status, _id| match ev {
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key:
                        keyboard::Key::Named(
                            keyboard::key::Named::Backspace | keyboard::key::Named::Delete,
                        ),
                    ..
                }) => Some(Message::DeleteSelectedBlocks),
                _ => None,
            }));
        }

        Subscription::batch(subs)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ConvergenceTick => {
                let measured = self.height_worker.drain_ready();
                if !measured.is_empty()
                    && let Some(doc) = self.active_document()
                    && let Ok(mut buf) = doc.doc.lock()
                {
                    for m in measured {
                        let _ = buf.apply_measured_height(m.block_idx, m.generation, m.height_px);
                    }
                }
                if self.has_pending_bg_favicons.swap(false, Ordering::AcqRel)
                    && let Ok(mut pending) = self.pending_bg_favicons.try_lock()
                    && !pending.is_empty()
                {
                    for (dom, bytes) in pending.drain(..) {
                        self.favicon_missing.remove(&dom);
                        self.favicon_handles
                            .insert(dom, image::Handle::from_bytes(bytes));
                    }
                }
                if let Some(tab_arc) = self.active_tab_model()
                    && let Ok(tab) = tab_arc.try_lock()
                    && tab.images_layout_epoch != self.last_images_epoch
                {
                    self.last_images_epoch = tab.images_layout_epoch;
                }
                let spell_rev = self.services.spell_cache.revision();
                if spell_rev != self.last_spell_revision {
                    self.last_spell_revision = spell_rev;
                    self.reconcile_focused_spell_issue();
                }
                if self.outline_open {
                    self.refresh_active_outline();
                }
                Task::none()
            }

            Message::Document(sig) => self.handle_document_signal(sig),

            Message::NewTabInPane(pane_id) => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                let doc_id = self.create_untitled_document();
                let title = self.documents[&doc_id].title.clone();
                let doc_arc = Arc::clone(&self.documents[&doc_id].doc);
                if let Some(tab_id) = self.workspace.open_tab_in_pane(pane_id, doc_id, title) {
                    self.tab_models.insert(
                        tab_id,
                        Arc::new(Mutex::new(LiveTabModel::new(
                            doc_id.0,
                            doc_arc,
                            self.keymap_mode,
                        ))),
                    );
                }
                self.workspace.focused_pane = pane_id;
                self.settings_open = false;
                self.on_active_document_changed();
                Task::none()
            }

            Message::SelectTab(pane_id, idx) => {
                self.workspace.select_tab(pane_id, idx);
                self.workspace.focused_pane = pane_id;
                self.on_active_document_changed();
                Task::none()
            }

            Message::CloseTab(pane_id, idx) => {
                if let Some(removed) = self.workspace.close_tab(pane_id, idx) {
                    self.tab_models.remove(&removed.tab_id);
                }
                self.status_toast.clear();
                self.on_active_document_changed();
                Task::none()
            }

            Message::TabDragStart(pane_id, tab_idx, title) => {
                self.workspace.select_tab(pane_id, tab_idx);
                let sole_tab = self.workspace.is_single_pane()
                    && self
                        .workspace
                        .tabs_of(pane_id)
                        .is_some_and(|t| t.len() <= 1);
                if sole_tab {
                    self.dragging_tab = None;
                } else {
                    self.dragging_tab = Some(DraggedTab {
                        from_pane: pane_id,
                        from_tab_idx: tab_idx,
                        title,
                    });
                }
                self.hovered_drop = None;
                self.sync_active_document_views();
                Task::none()
            }

            Message::TabHoverDrop(target) => {
                if self.dragging_tab.is_some() {
                    self.hovered_drop = target;
                }
                Task::none()
            }

            Message::TabDropOn(to_pane, zone) => {
                if let Some(drag) = self.dragging_tab.take()
                    && self
                        .workspace
                        .drop_tab(drag.from_pane, drag.from_tab_idx, to_pane, zone)
                {
                    self.on_active_document_changed();
                }
                self.hovered_drop = None;
                Task::none()
            }

            Message::TabDragCancel => {
                self.dragging_tab = None;
                self.hovered_drop = None;
                Task::none()
            }

            Message::TitlebarDrag => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                window::oldest().then(|id| id.map(window::drag).unwrap_or_else(Task::none))
            }

            Message::WindowDragResize(dir) => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                window::oldest().then(move |id| {
                    id.map(|w| window::drag_resize(w, dir))
                        .unwrap_or_else(Task::none)
                })
            }

            Message::WindowMinimize => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                window::oldest().then(|id| {
                    id.map(|w| window::minimize(w, true))
                        .unwrap_or_else(Task::none)
                })
            }

            Message::WindowToggleMaximize => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                window::oldest().then(|id| {
                    id.map(|w| {
                        window::is_maximized(w).map(move |m| Message::WindowMaximizedQueried(w, m))
                    })
                    .unwrap_or_else(Task::none)
                })
            }

            Message::WindowMaximizedQueried(id, is_max) => {
                let target = !is_max;
                self.window_maximized = target;
                window::maximize(id, target)
            }

            Message::WindowSystemMenu => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                window::oldest()
                    .then(|id| id.map(window::show_system_menu).unwrap_or_else(Task::none))
            }

            Message::WindowClose => {
                window::oldest().then(|id| id.map(window::close).unwrap_or_else(Task::none))
            }

            Message::ToggleFileMenu => {
                self.file_menu_open = !self.file_menu_open;
                self.file_menu_sub = FileMenuSubmenu::None;
                if self.file_menu_open {
                    self.settings_open = false;
                    self.dismiss_pane_popups();
                } else {
                    self.editor_has_focus = true;
                }
                Task::none()
            }

            Message::CloseFileMenu => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.editor_has_focus = true;
                Task::none()
            }

            Message::SetFileMenuSubmenu(sub) => {
                self.file_menu_sub = if self.file_menu_sub == sub {
                    FileMenuSubmenu::None
                } else {
                    sub
                };
                Task::none()
            }

            Message::OpenFileDialog => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Folio & Markdown", &["folio", "md", "markdown", "txt"])
                    .pick_file()
                {
                    let pane = self.workspace.focused_pane;
                    return self.open_path_in_pane(pane, path);
                }
                Task::none()
            }

            Message::OpenRecentFile(path) => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.settings_open = false;
                let pane = self.workspace.focused_pane;
                self.open_path_in_pane(pane, path)
            }

            Message::ClearRecentFiles => {
                self.recent_files.clear();
                self.file_menu_sub = FileMenuSubmenu::None;
                self.persist_settings();
                self.status_toast = "Cleared recent files".into();
                Task::none()
            }

            Message::SaveActiveDocument => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.save_active_document(false);
                Task::none()
            }

            Message::SaveAsActiveDocument => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.save_active_document(true);
                Task::none()
            }

            Message::ExportMarkdown => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.export_active(ExportFormat {
                    label: "Markdown",
                    ext: "md",
                });
                Task::none()
            }

            Message::ExportBibtex => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.export_active(ExportFormat {
                    label: "BibTeX",
                    ext: "bib",
                });
                Task::none()
            }
            Message::ExportCslJson => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.export_active(ExportFormat {
                    label: "CSL-JSON",
                    ext: "json",
                });
                Task::none()
            }
            Message::ExportHayagrivaYaml => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.export_active(ExportFormat {
                    label: "Hayagriva YAML",
                    ext: "yaml",
                });
                Task::none()
            }
            Message::ExportHtml => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.export_active(ExportFormat {
                    label: "HTML Essay",
                    ext: "html",
                });
                Task::none()
            }

            Message::SelectArticleFont(FontChoice(font)) => {
                self.typo.article_font = font;
                self.persist_settings();
                self.resubmit_active_convergence();
                if self.settings_open {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }

            Message::SelectTheme(ThemeChoice(theme)) => {
                self.theme = theme;
                self.persist_settings();
                if self.settings_open {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }

            Message::SelectDefaultCitationStyle(StyleChoice(style)) => {
                self.citation_style = style;
                self.persist_settings();
                self.status_toast =
                    format!("Default citation style set to {}", style.display_name());
                Task::none()
            }

            Message::SelectDefaultPlacement(placement) => {
                self.placement = placement;
                self.persist_settings();
                self.status_toast =
                    format!("Default placement set to {}", placement.display_name());
                Task::none()
            }

            Message::SelectDocumentCitationStyle(StyleChoice(style)) => {
                let Some(doc_id) = self.active_doc_id() else {
                    return Task::none();
                };
                let saved_path = if let Some(open) = self.documents.get_mut(&doc_id) {
                    open.citation_style = style;
                    open.has_custom_citation_settings = true;
                    open.path.clone().map(|p| {
                        (
                            p,
                            DocumentCitationSettings {
                                citation_style: open.citation_style,
                                placement: open.placement,
                            },
                        )
                    })
                } else {
                    None
                };
                if let Some((path, cfg)) = saved_path {
                    self.document_citations.insert(path, cfg);
                    self.persist_settings();
                }
                self.refresh_document_citations(doc_id, true)
            }

            Message::SelectDocumentPlacement(PlacementChoice(placement)) => {
                let Some(doc_id) = self.active_doc_id() else {
                    return Task::none();
                };
                let saved_path = if let Some(open) = self.documents.get_mut(&doc_id) {
                    open.placement = placement;
                    open.has_custom_citation_settings = true;
                    open.path.clone().map(|p| {
                        (
                            p,
                            DocumentCitationSettings {
                                citation_style: open.citation_style,
                                placement: open.placement,
                            },
                        )
                    })
                } else {
                    None
                };
                if let Some((path, cfg)) = saved_path {
                    self.document_citations.insert(path, cfg);
                    self.persist_settings();
                }
                self.refresh_document_citations(doc_id, true)
            }

            Message::ResetDocumentCitationsToDefault => {
                let Some(doc_id) = self.active_doc_id() else {
                    return Task::none();
                };
                let default_style = self.citation_style;
                let default_placement = self.placement;
                let saved_path = if let Some(open) = self.documents.get_mut(&doc_id) {
                    open.citation_style = default_style;
                    open.placement = default_placement;
                    open.has_custom_citation_settings = false;
                    open.path.clone()
                } else {
                    None
                };
                if let Some(path) = saved_path {
                    self.document_citations.remove(&path);
                    self.persist_settings();
                }
                self.refresh_document_citations(doc_id, true)
            }

            Message::SetAlignment(mode) => {
                if self.typo.alignment != mode {
                    self.typo.alignment = mode;
                    self.persist_settings();
                    self.resubmit_active_convergence();
                    if self.settings_open {
                        self.ensure_font_preview_fresh();
                    }
                }
                Task::none()
            }

            Message::SetRasterMode(RasterChoice(mode)) => {
                if self.raster_mode != mode {
                    self.raster_mode = mode;
                    self.persist_settings();
                }
                Task::none()
            }

            Message::SetLigatures(enabled) => {
                if self.typo.enable_ligatures != enabled {
                    self.typo.enable_ligatures = enabled;
                    self.persist_settings();
                    self.resubmit_active_convergence();
                    if self.settings_open {
                        self.ensure_font_preview_fresh();
                    }
                }
                Task::none()
            }

            Message::SetHyphenation(enabled) => {
                if self.typo.enable_hyphenation != enabled {
                    self.typo.enable_hyphenation = enabled;
                    self.persist_settings();
                    self.resubmit_active_convergence();
                    if self.settings_open {
                        self.ensure_font_preview_fresh();
                    }
                }
                Task::none()
            }

            Message::SetHangingPunctuation(enabled) => {
                if self.typo.enable_hanging_punctuation != enabled {
                    self.typo.enable_hanging_punctuation = enabled;
                    self.persist_settings();
                    self.resubmit_active_convergence();
                    if self.settings_open {
                        self.ensure_font_preview_fresh();
                    }
                }
                Task::none()
            }

            Message::SetFocusDimming(FocusDimmingChoice(mode)) => {
                if self.focus_dimming != mode {
                    self.focus_dimming = mode;
                    self.persist_settings();
                }
                Task::none()
            }

            Message::CycleFocusDimming => {
                self.focus_dimming = match self.focus_dimming {
                    FocusDimmingMode::Off => FocusDimmingMode::Paragraph,
                    FocusDimmingMode::Paragraph => FocusDimmingMode::Sentence,
                    FocusDimmingMode::Sentence => FocusDimmingMode::Off,
                };
                self.persist_settings();
                Task::none()
            }

            Message::SetTypewriter(enabled) => {
                if self.typewriter_scroll != enabled {
                    self.typewriter_scroll = enabled;
                    self.persist_settings();
                }
                Task::none()
            }

            Message::ToggleTypewriter => {
                self.typewriter_scroll = !self.typewriter_scroll;
                self.persist_settings();
                Task::none()
            }

            Message::SetKeymap(mode) => {
                if self.keymap_mode != mode {
                    self.keymap_mode = mode;
                    for tab_arc in self.tab_models.values() {
                        if let Ok(mut tab) = tab_arc.lock() {
                            tab.keymap.set_mode(self.keymap_mode);
                        }
                    }
                    self.persist_settings();
                    self.status_toast = match self.keymap_mode {
                        KeymapMode::Emacs => "Switched to Emacs keybindings".into(),
                        KeymapMode::Cua => "Switched to CUA keybindings".into(),
                    };
                }
                Task::none()
            }

            Message::SetSpellcheck(enabled) => {
                if self.spellcheck_enabled != enabled {
                    self.spellcheck_enabled = enabled;
                    self.persist_settings();
                    if !self.spellcheck_enabled {
                        self.focused_spell_issue_idx = None;
                        self.focused_spell_issue = None;
                        for tab_arc in self.tab_models.values() {
                            if let Ok(mut tab) = tab_arc.lock() {
                                tab.active_word_ghost = None;
                            }
                        }
                    }
                    self.resubmit_active_spell_job();
                    self.status_toast = if self.spellcheck_enabled {
                        "Spellcheck enabled".into()
                    } else {
                        "Spellcheck paused".into()
                    };
                }
                Task::none()
            }

            Message::ToggleChrome | Message::ToggleSettings => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.settings_open = !self.settings_open;
                if self.settings_open {
                    self.ensure_font_preview_fresh();
                } else {
                    self.editor_has_focus = true;
                }
                Task::none()
            }

            Message::SelectSettingsTab(tab) => {
                self.settings_tab = tab;
                if tab == SettingsTab::Typography {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }

            Message::CloseSettings => {
                self.settings_open = false;
                self.editor_has_focus = true;
                Task::none()
            }

            Message::DismissOverlay => {
                let dismissed_block_menu = self.block_menu.take().is_some();
                if self.file_menu_open {
                    self.file_menu_open = false;
                    self.file_menu_sub = FileMenuSubmenu::None;
                    self.editor_has_focus = true;
                } else if self.editing_citation.take().is_some() {
                    self.editor_has_focus = true;
                } else if dismissed_block_menu {
                    self.clear_active_block_selection();
                    self.editor_has_focus = true;
                } else if self.context_menu.take().is_some() || self.insert_picker.take().is_some()
                {
                    self.editor_has_focus = true;
                } else if self.kill_ring_picker.is_some() {
                    self.kill_ring_picker = None;
                    self.editor_has_focus = true;
                } else if self.settings_open {
                    self.settings_open = false;
                    self.editor_has_focus = true;
                } else if self.autocomplete.is_some() {
                    self.autocomplete = None;
                }
                Task::none()
            }

            Message::StepFontSize(delta) => {
                self.typo.font_size_px = (self.typo.font_size_px + delta).clamp(12.0, 28.0);
                self.persist_settings();
                self.resubmit_active_convergence();
                if self.settings_open {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }

            Message::StepLineHeight(delta) => {
                let next = ((self.typo.line_height_mult + delta) * 20.0).round() / 20.0;
                self.typo.line_height_mult = next.clamp(1.1, 2.4);
                self.persist_settings();
                self.resubmit_active_convergence();
                if self.settings_open {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }

            Message::StepMeasure(delta) => {
                self.typo.measure_px = (self.typo.measure_px + delta).clamp(440.0, 960.0);
                self.persist_settings();
                self.resubmit_active_convergence();
                Task::none()
            }

            Message::ToggleOutline => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.outline_open = !self.outline_open;
                if self.outline_open {
                    self.refresh_active_outline();
                }
                self.persist_settings();
                self.editor_has_focus = true;
                Task::none()
            }

            Message::ToggleRightPanel => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.right_panel_open = !self.right_panel_open;
                self.persist_settings();
                if self.right_panel_open {
                    return self.on_right_drawer_activated(self.right_drawer_tab);
                }
                self.editor_has_focus = true;
                Task::none()
            }

            Message::SelectRightDrawer(drawer) => {
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                self.right_panel_open = true;
                self.right_drawer_tab = drawer;
                self.persist_settings();
                self.on_right_drawer_activated(drawer)
            }

            Message::ToggleDrawer(drawer) => {
                self.settings_open = false;
                self.file_menu_open = false;
                self.file_menu_sub = FileMenuSubmenu::None;
                if self.right_panel_open && self.right_drawer_tab == drawer {
                    self.right_panel_open = false;
                    self.persist_settings();
                    self.editor_has_focus = true;
                    return Task::none();
                }
                self.right_panel_open = true;
                self.right_drawer_tab = drawer;
                self.persist_settings();
                self.on_right_drawer_activated(drawer)
            }

            Message::ToggleSpellcheck => {
                self.spellcheck_enabled = !self.spellcheck_enabled;
                self.persist_settings();
                if !self.spellcheck_enabled {
                    self.focused_spell_issue_idx = None;
                    self.focused_spell_issue = None;
                    for tab_arc in self.tab_models.values() {
                        if let Ok(mut tab) = tab_arc.lock() {
                            tab.active_word_ghost = None;
                        }
                    }
                }
                self.resubmit_active_spell_job();
                self.status_toast = if self.spellcheck_enabled {
                    "Spellcheck enabled".into()
                } else {
                    "Spellcheck paused".into()
                };
                Task::none()
            }

            Message::ApplySpellSuggestion {
                block,
                raw_range,
                word,
                replacement,
            } => {
                self.context_menu = None;
                self.editor_has_focus = true;
                let mut mutated_doc = None;
                if let Some(tab_arc) = self.active_tab_model()
                    && let Ok(mut tab) = tab_arc.lock()
                {
                    let doc_arc = Arc::clone(&tab.doc);
                    if let Ok(mut doc) = doc_arc.lock()
                        && block < doc.block_count()
                        && doc.block_text(block).get(raw_range.clone()) == Some(word.as_str())
                    {
                        let r =
                            DocPos::new(block, raw_range.start)..DocPos::new(block, raw_range.end);
                        let out = doc.replace_range(r, &replacement, tab.session.cursor);
                        tab.session.cursor = out.new_cursor;
                        tab.session.clear_selection();
                        tab.active_word_ghost = None;
                        mutated_doc = Some(DocId(tab.doc_id));
                    }
                }
                self.focused_spell_issue = None;
                if let Some(id) = mutated_doc {
                    if let Some(open) = self.documents.get_mut(&id) {
                        open.dirty = true;
                    }
                    self.workspace.update_doc_meta(id, None, true);
                    self.resubmit_active_spell_job();
                    return self.refresh_document_citations(id, false);
                }
                Task::none()
            }

            Message::AddWordToDictionary(word) => {
                self.context_menu = None;
                self.editor_has_focus = true;
                if self.personal_dict.add_word(&word) {
                    let _ = self.personal_dict.save_default();
                    self.services
                        .spell_personal
                        .store(Arc::new(self.personal_dict.words().clone()));
                    self.services
                        .spell_dict_epoch
                        .fetch_add(1, Ordering::AcqRel);
                    self.focused_spell_issue = None;
                    self.resubmit_active_spell_job();
                    self.status_toast = format!("Added \"{word}\" to personal dictionary");
                }
                Task::none()
            }

            Message::IgnoreWordInSession(word) => {
                self.context_menu = None;
                self.editor_has_focus = true;
                if self.session_ignore_words.insert(word.clone()) {
                    self.services
                        .spell_ignore
                        .store(Arc::new(self.session_ignore_words.clone()));
                    self.services
                        .spell_dict_epoch
                        .fetch_add(1, Ordering::AcqRel);
                    self.focused_spell_issue = None;
                    self.resubmit_active_spell_job();
                    self.status_toast = format!("Ignoring \"{word}\" for this session");
                }
                Task::none()
            }

            Message::StepSpellingIssue { forward } => {
                self.context_menu = None;
                self.editor_has_focus = true;
                let issues = self.services.spell_cache.doc_issues();
                if issues.is_empty() {
                    self.focused_spell_issue_idx = None;
                    self.focused_spell_issue = None;
                    self.status_toast = "No spelling issues in this document".into();
                    return Task::none();
                }
                let next_idx = match self.focused_spell_issue_idx {
                    Some(cur) if cur < issues.len() => {
                        if forward {
                            (cur + 1) % issues.len()
                        } else if cur == 0 {
                            issues.len() - 1
                        } else {
                            cur - 1
                        }
                    }
                    _ => {
                        if forward {
                            0
                        } else {
                            issues.len() - 1
                        }
                    }
                };
                self.focus_spelling_issue(next_idx)
            }

            Message::FocusSpellingIssueAt(idx) => {
                self.context_menu = None;
                self.editor_has_focus = true;
                self.focus_spelling_issue(idx)
            }

            Message::AutoCorrectFocusedIssue => {
                let issues = self.services.spell_cache.doc_issues();
                if issues.is_empty() {
                    self.status_toast = "No spelling issues to fix".into();
                    return Task::none();
                }
                let idx = self
                    .focused_spell_issue_idx
                    .filter(|&i| i < issues.len())
                    .unwrap_or(0);
                let issue = issues[idx].clone();
                let suggestions = self.suggest_for_word(&issue.word, 1);
                if let Some(replacement) = suggestions.into_iter().next() {
                    let msg = Message::ApplySpellSuggestion {
                        block: issue.block,
                        raw_range: issue.raw_range,
                        word: issue.word,
                        replacement,
                    };
                    return self.update(msg);
                } else {
                    self.status_toast = format!("No automatic suggestion for \"{}\"", issue.word);
                }
                Task::none()
            }

            Message::AutoCorrectAllIssues => {
                let issues = self.services.spell_cache.doc_issues();
                if issues.is_empty() {
                    self.status_toast = "No spelling issues to fix".into();
                    return Task::none();
                }
                // Apply corrections in reverse document order so earlier byte offsets never shift.
                let mut fixed = 0usize;
                let mut mutated_doc = None;
                if let Some(tab_arc) = self.active_tab_model()
                    && let Ok(mut tab) = tab_arc.lock()
                {
                    let doc_arc = Arc::clone(&tab.doc);
                    if let Ok(mut doc) = doc_arc.lock() {
                        for issue in issues.iter().rev() {
                            if issue.block >= doc.block_count() {
                                continue;
                            }
                            if doc.block_text(issue.block).get(issue.raw_range.clone())
                                != Some(issue.word.as_str())
                            {
                                continue;
                            }
                            if let Some(replacement) =
                                self.suggest_for_word(&issue.word, 1).into_iter().next()
                            {
                                let r = DocPos::new(issue.block, issue.raw_range.start)
                                    ..DocPos::new(issue.block, issue.raw_range.end);
                                let out = doc.replace_range(r, &replacement, tab.session.cursor);
                                tab.session.cursor = out.new_cursor;
                                fixed += 1;
                            }
                        }
                        if fixed > 0 {
                            tab.session.clear_selection();
                            tab.active_word_ghost = None;
                            mutated_doc = Some(DocId(tab.doc_id));
                        }
                    }
                }
                self.focused_spell_issue_idx = None;
                self.focused_spell_issue = None;
                if let Some(id) = mutated_doc {
                    if let Some(open) = self.documents.get_mut(&id) {
                        open.dirty = true;
                    }
                    self.workspace.update_doc_meta(id, None, true);
                    self.resubmit_active_spell_job();
                    self.status_toast = format!("Auto-corrected {fixed} spelling issue(s)");
                    return self.refresh_document_citations(id, false);
                } else {
                    self.status_toast = "No confident automatic fixes found".into();
                }
                Task::none()
            }

            Message::JumpToBlock(block_idx) => {
                self.editor_has_focus = true;
                self.dismiss_pane_popups();
                if let Some(tab_arc) = self.active_tab_model()
                    && let Ok(mut tab) = tab_arc.lock()
                {
                    let doc_arc = Arc::clone(&tab.doc);
                    if let Ok(doc) = doc_arc.lock() {
                        let clamped_block = block_idx.min(doc.block_count().saturating_sub(1));
                        tab.session.cursor = DocPos::new(clamped_block, 0);
                        tab.session.clear_selection();
                        let max_scroll = (doc.total_height() - f64::from(tab.last_viewport_height)
                            + 200.0)
                            .max(0.0);
                        tab.scroll_y =
                            (doc.block_y_offset(clamped_block) - 48.0).clamp(0.0, max_scroll);
                    }
                }
                Task::none()
            }

            Message::OpenInsertPicker(pane_id, after_block, x, y) => {
                let pane_changed = self.workspace.focused_pane != pane_id;
                self.workspace.focused_pane = pane_id;
                self.block_menu = None;
                self.context_menu = None;
                self.autocomplete = None;
                if pane_changed {
                    self.sync_active_document_views();
                }
                self.insert_picker = Some(InsertPickerState {
                    pane_id,
                    after_block,
                    x,
                    y,
                });
                Task::none()
            }

            Message::InsertBlockType(pane_id, after_block, block_type) => {
                self.insert_picker = None;
                self.editor_has_focus = true;
                let block_data = if block_type == BlockType::Image {
                    let Some(picked) = rfd::FileDialog::new()
                        .set_title("Insert Image")
                        .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
                        .pick_file()
                    else {
                        return Task::none();
                    };
                    let path_str = picked.to_string_lossy().into_owned();
                    let alt = picked
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Image")
                        .to_owned();
                    self.ensure_image_loaded(&path_str, None);
                    BlockData::Image {
                        alt,
                        path: path_str,
                        raw_edit: None,
                    }
                } else {
                    block_type.default_data()
                };

                if let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned()
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            let prev_block = tab.session.cursor.block;
                            if prev_block < doc.block_count() {
                                doc.commit_transient_edit(prev_block);
                            }
                            let cur = tab.session.cursor;
                            let out = doc.insert_block(after_block + 1, block_data, cur);
                            tab.session.cursor = out.new_cursor;
                            tab.session.clear_selection();
                            tab.selected_blocks.clear();
                            tab.scroll_caret_into_view(&doc);
                        }
                    }
                    self.mark_document_dirty(tab_entry.doc_id);
                    return self.refresh_document_citations(tab_entry.doc_id, false);
                }
                Task::none()
            }

            Message::ReplaceImageBlock(pane_id, block_idx) => {
                self.dismiss_pane_popups();
                self.editor_has_focus = true;
                let Some(picked) = rfd::FileDialog::new()
                    .set_title("Replace Image")
                    .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
                    .pick_file()
                else {
                    return Task::none();
                };
                let path_str = picked.to_string_lossy().into_owned();
                let alt = picked
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Image")
                    .to_owned();
                self.ensure_image_loaded(&path_str, None);

                if let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned()
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            let cur = tab.session.cursor;
                            let out = doc.set_image_block(block_idx, path_str, alt, cur);
                            tab.session.cursor = out.new_cursor;
                            tab.session.clear_selection();
                        }
                    }
                    self.mark_document_dirty(tab_entry.doc_id);
                    return self.refresh_document_citations(tab_entry.doc_id, false);
                }
                Task::none()
            }

            Message::ShiftHeldChanged(held) => {
                self.shift_held = held;
                Task::none()
            }

            Message::BlockGripperPress(pane_id, block_idx, anchor_x, anchor_y) => {
                let pane_changed = self.workspace.focused_pane != pane_id;
                self.workspace.focused_pane = pane_id;
                self.insert_picker = None;
                self.context_menu = None;
                self.autocomplete = None;
                if pane_changed {
                    self.sync_active_document_views();
                }

                // While Shift is held, clicking any block's drag handle toggles that block in
                // the multi-block selection and keeps the Block Action Menu synced live.
                if self.shift_held {
                    if let Some(tab_entry) = self.workspace.active_tab_of(pane_id)
                        && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id)
                        && let Ok(mut tab) = tab_arc.lock()
                    {
                        if tab.selected_blocks.contains(&block_idx) {
                            tab.selected_blocks.remove(&block_idx);
                        } else {
                            tab.selected_blocks.insert(block_idx);
                        }
                        tab.session.clear_selection();
                        if let Some(&anchor_blk) = if tab.selected_blocks.contains(&block_idx) {
                            Some(&block_idx)
                        } else {
                            tab.selected_blocks.iter().next_back()
                        } {
                            let (mx, my) = tab
                                .visible_blocks
                                .iter()
                                .find(|br| br.block_idx == anchor_blk)
                                .map_or((anchor_x, anchor_y), |br| {
                                    ((br.x - 4.0).max(44.0), br.grip_y.max(16.0))
                                });
                            self.block_menu = Some(BlockMenuState {
                                pane_id,
                                block_idx: anchor_blk,
                                x: mx,
                                y: my,
                            });
                        } else {
                            self.block_menu = None;
                        }
                    }
                    return Task::none();
                }

                self.block_menu = None;
                let start_wy = self
                    .workspace
                    .active_tab_of(pane_id)
                    .and_then(|e| self.tab_models.get(&e.tab_id))
                    .and_then(|arc| arc.lock().ok())
                    .map(|t| {
                        if t.last_pointer_window_y > 0.0 {
                            t.last_pointer_window_y
                        } else {
                            t.canvas_origin_y + anchor_y + 12.0
                        }
                    })
                    .unwrap_or(anchor_y + 48.0);
                self.block_drag = Some(BlockDragState {
                    pane_id,
                    from_block: block_idx,
                    anchor_x,
                    anchor_y,
                    start_window_y: start_wy,
                    moved: false,
                    drop_idx: block_idx,
                    drop_indicator_y: None,
                });
                Task::none()
            }

            Message::BlockDragMove(window_y) => {
                if let Some(ref mut drag) = self.block_drag {
                    if (window_y - drag.start_window_y).abs() > 6.0 {
                        drag.moved = true;
                    }
                    if drag.moved
                        && let Some(tab_entry) = self.workspace.active_tab_of(drag.pane_id)
                        && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id)
                        && let Ok(tab) = tab_arc.lock()
                    {
                        let local_y = window_y - tab.canvas_origin_y;
                        let total_blocks = tab.doc.lock().map(|d| d.block_count()).unwrap_or(1);
                        let (drop_idx, drop_y) =
                            tab.compute_block_drop_target(local_y, total_blocks);
                        drag.drop_idx = drop_idx;
                        drag.drop_indicator_y = Some(drop_y);
                    }
                }
                Task::none()
            }

            Message::BlockDragRelease => {
                if let Some(drag) = self.block_drag.take() {
                    if !drag.moved {
                        // Simple click on the gripper highlights this block (preserving any
                        // multi-block selection that already contains it) and opens the Block Action Menu.
                        if let Some(tab_entry) = self.workspace.active_tab_of(drag.pane_id)
                            && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id)
                            && let Ok(mut tab) = tab_arc.lock()
                        {
                            if !tab.selected_blocks.contains(&drag.from_block) {
                                tab.selected_blocks.clear();
                                tab.selected_blocks.insert(drag.from_block);
                            }
                            tab.session.clear_selection();
                        }
                        self.block_menu = Some(BlockMenuState {
                            pane_id: drag.pane_id,
                            block_idx: drag.from_block,
                            x: drag.anchor_x,
                            y: drag.anchor_y,
                        });
                    } else if let Some(tab_entry) =
                        self.workspace.active_tab_of(drag.pane_id).cloned()
                        && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                    {
                        let mut moved_any = false;
                        if let Ok(mut tab) = tab_arc.lock() {
                            let doc_arc = Arc::clone(&tab.doc);
                            if let Ok(mut doc) = doc_arc.lock() {
                                let cur = tab.session.cursor;
                                if tab.selected_blocks.len() > 1
                                    && tab.selected_blocks.contains(&drag.from_block)
                                {
                                    let indices: Vec<usize> =
                                        tab.selected_blocks.iter().copied().collect();
                                    let prev_ver = doc.version();
                                    let out = doc.move_blocks(&indices, drag.drop_idx, cur);
                                    if doc.version() != prev_ver {
                                        tab.session.cursor = out.new_cursor;
                                        tab.session.clear_selection();
                                        moved_any = true;
                                    }
                                    tab.selected_blocks.clear();
                                } else {
                                    let from = drag.from_block;
                                    let gap = drag.drop_idx;
                                    if gap != from && gap != from + 1 {
                                        let target = if gap > from + 1 { gap - 1 } else { gap };
                                        let out = doc.move_block(from, target, cur);
                                        tab.session.cursor = out.new_cursor;
                                        tab.session.clear_selection();
                                        moved_any = true;
                                    }
                                    tab.selected_blocks.clear();
                                }
                            }
                        }
                        self.hovered_block = None;
                        self.editor_has_focus = true;
                        if moved_any {
                            self.mark_document_dirty(tab_entry.doc_id);
                            return self.refresh_document_citations(tab_entry.doc_id, false);
                        }
                    }
                }
                Task::none()
            }

            Message::DeleteSelectedBlocks => {
                let (pane_id, fallback_idx) = self
                    .block_menu
                    .as_ref()
                    .map_or((self.workspace.focused_pane, 0), |m| {
                        (m.pane_id, m.block_idx)
                    });
                self.update(Message::BlockMenuDelete(pane_id, fallback_idx))
            }

            Message::BlockMenuConvert(pane_id, block_idx, target_type) => {
                self.block_menu = None;
                self.editor_has_focus = true;
                if let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned()
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            let cur = tab.session.cursor;
                            let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                                vec![block_idx]
                            } else {
                                tab.selected_blocks.iter().copied().collect()
                            };
                            let out = doc.convert_blocks_type(&targets, target_type, cur);
                            tab.session.cursor = out.new_cursor;
                            tab.session.clear_selection();
                            tab.selected_blocks.clear();
                        }
                    }
                    self.mark_document_dirty(tab_entry.doc_id);
                    return self.refresh_document_citations(tab_entry.doc_id, false);
                }
                Task::none()
            }

            Message::BlockMenuDuplicate(pane_id, block_idx) => {
                self.block_menu = None;
                self.editor_has_focus = true;
                if let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned()
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            let cur = tab.session.cursor;
                            let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                                vec![block_idx]
                            } else {
                                tab.selected_blocks.iter().copied().collect()
                            };
                            let out = doc.duplicate_blocks(&targets, cur);
                            tab.session.cursor = out.new_cursor;
                            tab.session.clear_selection();
                            tab.selected_blocks.clear();
                        }
                    }
                    self.mark_document_dirty(tab_entry.doc_id);
                    return self.refresh_document_citations(tab_entry.doc_id, false);
                }
                Task::none()
            }

            Message::BlockMenuDelete(pane_id, block_idx) => {
                self.block_menu = None;
                self.hovered_block = None;
                self.editor_has_focus = true;
                if let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned()
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            let cur = tab.session.cursor;
                            let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                                vec![block_idx]
                            } else {
                                tab.selected_blocks.iter().copied().collect()
                            };
                            let out = doc.delete_blocks(&targets, cur);
                            tab.session.cursor = out.new_cursor;
                            tab.session.clear_selection();
                            tab.selected_blocks.clear();
                        }
                    }
                    self.mark_document_dirty(tab_entry.doc_id);
                    return self.refresh_document_citations(tab_entry.doc_id, false);
                }
                Task::none()
            }

            Message::ContextCut => self.run_context_command(EditorCommand::KillRegion, true),
            Message::ContextCopy => self.run_context_command(EditorCommand::CopyRegion, false),
            Message::ContextPaste => {
                self.context_menu = None;
                self.editor_has_focus = true;
                clipboard::read().map(Message::ContextPasteReady)
            }
            Message::ContextPasteReady(clip) => {
                let pane = self.workspace.focused_pane;
                if let Some(tab_entry) = self.workspace.active_tab_of(pane).cloned()
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    let mut pasted = false;
                    let mut trigger_out = None;
                    let mut caret_rect = Rect {
                        x: 120.0,
                        y: 120.0,
                        width: 2.0,
                        height: 24.0,
                    };
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            if let Some(text) = clip.filter(|s| !s.is_empty()) {
                                if tab.session.kill_ring.current() != Some(text.as_str()) {
                                    tab.session.kill_ring.push(text, false, false);
                                }
                                let _ = tab.session.execute(&mut doc, EditorCommand::Yank);
                                tab.scroll_caret_into_view(&doc);
                                pasted = true;
                            } else if tab.session.kill_ring.current().is_some() {
                                let _ = tab.session.execute(&mut doc, EditorCommand::Yank);
                                tab.scroll_caret_into_view(&doc);
                                pasted = true;
                            }
                            if pasted {
                                let pos = doc.clamp_pos(tab.session.cursor);
                                if doc.block(pos.block).data.supports_inline_markdown() {
                                    let text = doc.block_text(pos.block);
                                    if let Some(mut trig) =
                                        folio_core::detect_active_citation_trigger(
                                            &text, pos.offset,
                                        )
                                    {
                                        trig.block_idx = pos.block;
                                        trigger_out = Some(trig);
                                    }
                                }
                                caret_rect = tab.last_caret_rect;
                            }
                        }
                    }
                    if pasted {
                        self.mark_document_dirty(tab_entry.doc_id);
                        self.resubmit_active_spell_job();
                        let cite_task = self.refresh_document_citations(tab_entry.doc_id, false);
                        if let Some(trig) = trigger_out {
                            let fav_task = self.open_or_update_autocomplete(pane, trig, caret_rect);
                            return Task::batch([cite_task, fav_task]);
                        }
                        return cite_task;
                    }
                }
                Task::none()
            }
            Message::ContextSelectAll => {
                self.run_context_command(EditorCommand::MarkWholeBuffer, false)
            }
            Message::ContextUndo => self.run_context_command(EditorCommand::Undo, true),
            Message::ContextRedo => self.run_context_command(EditorCommand::Redo, true),
            Message::ContextInsertCitation => {
                self.context_menu = None;
                self.editor_has_focus = true;
                let pane = self.workspace.focused_pane;
                if let Some(tab_entry) = self.workspace.active_tab_of(pane).cloned()
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    let mut trigger_out = None;
                    let mut caret_rect = Rect {
                        x: 120.0,
                        y: 120.0,
                        width: 2.0,
                        height: 24.0,
                    };
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            tab.session.insert_text(&mut doc, "[@");
                            let pos = doc.clamp_pos(tab.session.cursor);
                            let text = doc.block_text(pos.block);
                            if let Some(mut trig) =
                                folio_core::detect_active_citation_trigger(&text, pos.offset)
                            {
                                trig.block_idx = pos.block;
                                trigger_out = Some(trig);
                            }
                            caret_rect = tab.last_caret_rect;
                        }
                    }
                    self.mark_document_dirty(tab_entry.doc_id);
                    if let Some(trig) = trigger_out {
                        return self.open_or_update_autocomplete(pane, trig, caret_rect);
                    }
                }
                Task::none()
            }

            Message::BookmarksQueryChanged(q) => {
                self.bookmarks_query = q;
                self.bookmarks_page = 0;
                self.refresh_bookmarks_drawer_cache()
            }

            Message::BookmarksPageStep(delta) => {
                let next = (self.bookmarks_page as isize + delta).max(0) as usize;
                self.bookmarks_page = next;
                self.refresh_bookmarks_drawer_cache()
            }

            Message::SetLibraryFilter(filter) => {
                self.library_filter = filter;
                self.bookmarks_page = 0;
                self.refresh_bookmarks_drawer_cache()
            }

            Message::CiteBookmarkKey(cite_key) => self.insert_citation_at_active_cursor(&cite_key),

            Message::ForgetUrl(url) => {
                let store = Arc::clone(&self.citation_store);
                let index = Arc::clone(&self.search_index);
                let label = truncate(&url, 48);
                Task::perform(
                    async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(mut guard) = store.lock() {
                                let _ = guard.forget_url(&url);
                                if let Ok(all) = guard.list_all_with_usage() {
                                    index.store(Arc::new(CitationSearchIndex::build(all)));
                                }
                            }
                        })
                        .await;
                        format!("Forgot {label}")
                    },
                    |toast| Message::LibraryReloaded {
                        toast,
                        domains_to_warm: Vec::new(),
                    },
                )
            }

            Message::ForgetDomain(url_or_domain) => {
                let dom = normalize_domain(&url_or_domain);
                self.favicon_handles.remove(&dom);
                let store = Arc::clone(&self.citation_store);
                let index = Arc::clone(&self.search_index);
                Task::perform(
                    async move {
                        let removed = tokio::task::spawn_blocking(move || {
                            if let Ok(mut guard) = store.lock() {
                                let n = guard.forget_domain(&dom).unwrap_or(0);
                                if let Ok(all) = guard.list_all_with_usage() {
                                    index.store(Arc::new(CitationSearchIndex::build(all)));
                                }
                                (n, dom)
                            } else {
                                (0, dom)
                            }
                        })
                        .await
                        .unwrap_or_else(|_| (0, String::new()));
                        format!("Forgot {} entries from {}", removed.0, removed.1)
                    },
                    |toast| Message::LibraryReloaded {
                        toast,
                        domains_to_warm: Vec::new(),
                    },
                )
            }

            Message::StartFirefoxSyncSignIn => {
                match PendingFxAuth::begin(SyncEndpoints::default()) {
                    Ok(pending) => {
                        let url = pending.auth_url.clone();
                        open_url_in_browser(&url);
                        self.pending_fxa = Some(pending);
                        self.fxa_redirect_input.clear();
                        self.status_toast =
                            "Browser opened for Mozilla Accounts. Paste redirect URL in Settings."
                                .into();
                        return operation::focus(Id::new("fxa-redirect-input"));
                    }
                    Err(e) => {
                        self.status_toast = format!("Could not start Firefox Sync sign-in: {e}");
                    }
                }
                Task::none()
            }

            Message::FxaRedirectInputChanged(v) => {
                self.fxa_redirect_input = v;
                Task::none()
            }

            Message::CopyFirefoxAuthUrl => {
                if let Some(ref pending) = self.pending_fxa {
                    self.status_toast = "Copied Mozilla Accounts sign-in URL".into();
                    return clipboard::write(pending.auth_url.clone());
                }
                Task::none()
            }

            Message::CancelFirefoxSyncSignIn => {
                self.pending_fxa = None;
                self.fxa_redirect_input.clear();
                Task::none()
            }

            Message::CompleteFirefoxSyncSignIn => {
                let Some(pending) = self.pending_fxa.clone() else {
                    return Task::none();
                };
                let input = self.fxa_redirect_input.trim().to_owned();
                if input.is_empty() {
                    self.status_toast = "Paste the redirect URL or code from your browser".into();
                    return Task::none();
                }
                self.cloud_sync_in_flight = true;
                self.status_toast = "Connecting Mozilla Accounts…".into();
                let client = self.http_client.clone();
                Task::perform(
                    async move {
                        exchange_code_for_credentials(&client, &pending, &input)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    Message::FirefoxSignInFinished,
                )
            }

            Message::FirefoxSignInFinished(res) => {
                self.cloud_sync_in_flight = false;
                match res {
                    Ok(creds) => {
                        if let Some(path) = FirefoxSyncCredentials::default_path() {
                            let _ = creds.save(&path);
                        }
                        let label = creds
                            .email
                            .clone()
                            .unwrap_or_else(|| "Mozilla Account".to_owned());
                        self.sync_creds = Some(creds);
                        self.pending_fxa = None;
                        self.fxa_redirect_input.clear();
                        self.status_toast = format!("Connected {label}; syncing history…");
                        return self.spawn_cloud_sync();
                    }
                    Err(err) => {
                        self.status_toast = format!("Firefox Sync sign-in failed: {err}");
                    }
                }
                Task::none()
            }

            Message::TriggerCloudSync => self.spawn_cloud_sync(),

            Message::CloudSyncFinished(res) => {
                self.cloud_sync_in_flight = false;
                match res {
                    Ok((updated_creds, batch)) => {
                        if let Some(path) = FirefoxSyncCredentials::default_path() {
                            let _ = updated_creds.save(&path);
                        }
                        self.sync_creds = Some(updated_creds);
                        let store = Arc::clone(&self.citation_store);
                        let index = Arc::clone(&self.search_index);
                        return Task::perform(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    let mut domains_to_warm: Vec<String> = Vec::new();
                                    let mut bm_added = 0usize;
                                    let mut hist_added = 0usize;
                                    if let Ok(mut guard) = store.lock() {
                                        if !batch.bookmarks.is_empty()
                                            && let Ok(st) =
                                                guard.upsert_firefox_bookmarks(&batch.bookmarks)
                                        {
                                            bm_added = st.inserted;
                                        }
                                        if !batch.history.is_empty()
                                            && let Ok(st) =
                                                guard.upsert_history_entries(&batch.history)
                                        {
                                            hist_added = st.inserted;
                                        }
                                        if let Ok(all) = guard.list_all_with_usage() {
                                            for e in all.iter().take(24) {
                                                domains_to_warm.push(e.domain());
                                            }
                                            index.store(Arc::new(CitationSearchIndex::build(all)));
                                        }
                                    }
                                    (
                                        format!(
                                            "Firefox Sync archived +{bm_added} bookmarks, +{hist_added} history"
                                        ),
                                        domains_to_warm,
                                    )
                                })
                                .await
                                .unwrap_or_else(|_| ("Firefox Sync finished".into(), Vec::new()))
                            },
                            |(toast, domains_to_warm)| Message::LibraryReloaded {
                                toast,
                                domains_to_warm,
                            },
                        );
                    }
                    Err(err) => {
                        self.status_toast = format!("Firefox Sync error: {err}");
                    }
                }
                Task::none()
            }

            Message::DisconnectFirefoxSync => {
                self.pending_fxa = None;
                self.fxa_redirect_input.clear();
                if let Some(creds) = self.sync_creds.take() {
                    if let Some(path) = FirefoxSyncCredentials::default_path() {
                        let _ = FirefoxSyncCredentials::delete(&path);
                    }
                    let client = self.http_client.clone();
                    self.status_toast =
                        "Disconnected Firefox Sync (local history archive kept)".into();
                    return Task::perform(
                        async move {
                            let _ = revoke_refresh_token(&client, &creds).await;
                        },
                        |()| Message::ConvergenceTick,
                    );
                }
                Task::none()
            }

            Message::FaviconFetched(domain, png_opt) => {
                self.favicon_fetching.remove(&domain);
                if let Some(png) = png_opt {
                    let _ = self.store_writer.send(StoreWriteOp::UpsertFavicon {
                        domain: domain.clone(),
                        png_bytes: png.clone(),
                    });
                    self.favicon_missing.remove(&domain);
                    self.favicon_handles
                        .insert(domain, image::Handle::from_bytes(png));
                } else {
                    self.favicon_missing.insert(domain);
                }
                Task::none()
            }

            Message::AcceptAutocompleteIndex(idx) => self.accept_autocomplete(idx),

            Message::CloseAutocomplete => {
                self.autocomplete = None;
                Task::none()
            }

            Message::TriggerEnrich(cite_key) => self.spawn_enrichment(&cite_key, None),

            Message::EnrichmentFinished { cite_key, result } => {
                if let Some(ref mut ed) = self.editing_citation
                    && ed.cite_key == cite_key
                {
                    ed.enriching = false;
                }
                match result {
                    Ok(patch) => {
                        if let Some(ref mut ed) = self.editing_citation
                            && ed.cite_key == cite_key
                        {
                            if let Some(ref t) = patch.title
                                && !t.trim().is_empty()
                            {
                                ed.title = t.trim().to_owned();
                            }
                            if let Some(ref authors) = patch.authors
                                && !authors.is_empty()
                            {
                                ed.authors = authors.join("; ");
                            }
                            if let Some(ref d) = patch.date
                                && !d.trim().is_empty()
                            {
                                ed.date = d.trim().to_owned();
                            }
                            if let Some(et) = patch.entry_type {
                                ed.entry_type = et;
                            }
                            if let Some(ref ct) = patch.container_title
                                && !ct.trim().is_empty()
                            {
                                ed.container_title = ct.trim().to_owned();
                            }
                            if let Some(ref pub_name) = patch.publisher
                                && !pub_name.trim().is_empty()
                            {
                                ed.publisher = pub_name.trim().to_owned();
                            }
                            if let Some(ref vol) = patch.volume
                                && !vol.trim().is_empty()
                            {
                                ed.volume = vol.trim().to_owned();
                            }
                            if let Some(ref iss) = patch.issue
                                && !iss.trim().is_empty()
                            {
                                ed.issue = iss.trim().to_owned();
                            }
                            if let Some(ref pages) = patch.pages
                                && !pages.trim().is_empty()
                            {
                                ed.pages = pages.trim().to_owned();
                            }
                            if let Some(ref doi) = patch.doi
                                && !doi.trim().is_empty()
                            {
                                ed.doi = doi.trim().to_owned();
                            }
                        }

                        if let Some(updated) =
                            self.search_index.load().with_patched_key(&cite_key, &patch)
                        {
                            self.search_index.store(Arc::new(updated));
                        }
                        let _ = self.store_writer.send(StoreWriteOp::UpdateMetadata {
                            cite_key: cite_key.clone(),
                            patch: Box::new(patch),
                        });
                        if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                            let _ = self.refresh_bookmarks_drawer_cache();
                        }
                        self.status_toast = format!("Enriched scholarly metadata for @{cite_key}");
                        return self.reformat_all_open_documents();
                    }
                    Err(err) => {
                        self.status_toast = format!("Offline fallback for @{cite_key}: {err}");
                    }
                }
                Task::none()
            }

            Message::OpenCitationEditor(cite_key) => {
                if let Some(cite) = self.search_index.load().get_by_key(&cite_key).cloned() {
                    self.settings_open = false;
                    self.dismiss_pane_popups();
                    self.hovered_citation = None;
                    self.editor_has_focus = false;
                    self.editing_citation = Some(CitationEditorState {
                        cite_key: cite.cite_key,
                        url: cite.url,
                        title: cite.title,
                        authors: cite.authors.join("; "),
                        date: cite.date.unwrap_or_default(),
                        accessed_at: cite.accessed_at,
                        entry_type: cite.entry_type,
                        container_title: cite.container_title.unwrap_or_default(),
                        publisher: cite.publisher.unwrap_or_default(),
                        volume: cite.volume.unwrap_or_default(),
                        issue: cite.issue.unwrap_or_default(),
                        pages: cite.pages.unwrap_or_default(),
                        doi: cite.doi.unwrap_or_default(),
                        enriching: false,
                    });
                    return operation::focus(Id::new("citation-editor-title"));
                } else {
                    self.status_toast = format!("Could not find citation @{cite_key} in library");
                }
                Task::none()
            }

            Message::CloseCitationEditor => {
                self.editing_citation = None;
                self.editor_has_focus = true;
                Task::none()
            }

            Message::EditorTitleChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.title = v;
                }
                Task::none()
            }
            Message::EditorAuthorsChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.authors = v;
                }
                Task::none()
            }
            Message::EditorDateChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.date = v;
                }
                Task::none()
            }
            Message::EditorAccessedChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.accessed_at = v;
                }
                Task::none()
            }
            Message::EditorEntryTypeSelected(kind) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.entry_type = kind;
                }
                Task::none()
            }
            Message::EditorContainerChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.container_title = v;
                }
                Task::none()
            }
            Message::EditorPublisherChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.publisher = v;
                }
                Task::none()
            }
            Message::EditorVolumeChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.volume = v;
                }
                Task::none()
            }
            Message::EditorIssueChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.issue = v;
                }
                Task::none()
            }
            Message::EditorPagesChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.pages = v;
                }
                Task::none()
            }
            Message::EditorDoiChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.doi = v;
                }
                Task::none()
            }
            Message::EnrichFromEditor => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.enriching = true;
                    let key = ed.cite_key.clone();
                    let doi_override =
                        (!ed.doi.trim().is_empty()).then(|| ed.doi.trim().to_owned());
                    return self.spawn_enrichment(&key, doi_override);
                }
                Task::none()
            }

            Message::SaveCitationEditor => {
                if let Some(ed) = self.editing_citation.take() {
                    let authors: Vec<String> = ed
                        .authors
                        .split(';')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let patch = MetadataUpdate {
                        title: Some(ed.title),
                        authors: Some(authors),
                        date: Some(ed.date),
                        publisher: Some(ed.publisher),
                        doi: Some(ed.doi),
                        entry_type: Some(ed.entry_type),
                        container_title: Some(ed.container_title),
                        volume: Some(ed.volume),
                        issue: Some(ed.issue),
                        pages: Some(ed.pages),
                        accessed_at: (!ed.accessed_at.trim().is_empty()).then_some(ed.accessed_at),
                        enriched: Some(true),
                    };
                    if let Some(updated) = self
                        .search_index
                        .load()
                        .with_patched_key(&ed.cite_key, &patch)
                    {
                        self.search_index.store(Arc::new(updated));
                    }
                    let _ = self.store_writer.send(StoreWriteOp::UpdateMetadata {
                        cite_key: ed.cite_key.clone(),
                        patch: Box::new(patch),
                    });
                    if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                        let _ = self.refresh_bookmarks_drawer_cache();
                    }
                    self.editor_has_focus = true;
                    self.status_toast = format!("Saved citation metadata for @{}", ed.cite_key);
                    return self.reformat_all_open_documents();
                }
                Task::none()
            }

            Message::CitationsFormatted {
                doc_id,
                seq,
                occs,
                formatted,
            } => {
                self.apply_formatted_citations(doc_id, seq, occs, formatted);
                Task::none()
            }

            Message::LibraryReloaded {
                toast,
                domains_to_warm,
            } => {
                self.status_toast = toast;
                let mut tasks = Vec::new();
                if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                    tasks.push(self.refresh_bookmarks_drawer_cache());
                }
                if !domains_to_warm.is_empty() {
                    tasks.push(self.queue_missing_favicons(domains_to_warm));
                }
                Task::batch(tasks)
            }

            Message::KillRingQueryChanged(q) => {
                if let Some(ref mut picker) = self.kill_ring_picker {
                    picker.query = q;
                }
                Task::none()
            }

            Message::KillRingPick(ring_index) => {
                self.editor_has_focus = true;
                if let Some(picker) = self.kill_ring_picker.take()
                    && let Some(tab_entry) = self.workspace.active_tab_of(picker.pane_id)
                    && let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned()
                {
                    let doc_id = tab_entry.doc_id;
                    if let Ok(mut tab) = tab_arc.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        if let Ok(mut doc) = doc_arc.lock() {
                            tab.session.yank_from_kill_ring(&mut doc, ring_index);
                        }
                    }
                    self.mark_document_dirty(doc_id);
                    return self.refresh_document_citations(doc_id, false);
                }
                Task::none()
            }

            Message::CloseKillRingPicker => {
                self.kill_ring_picker = None;
                self.editor_has_focus = true;
                Task::none()
            }
        }
    }

    fn dismiss_pane_popups(&mut self) {
        self.insert_picker = None;
        self.block_menu = None;
        self.context_menu = None;
        self.block_drag = None;
        self.hovered_citation = None;
    }

    /// Synchronizes every document-scoped sidebar, inline label table, and spellcheck job
    /// whenever the focused pane or its active tab changes.
    fn sync_active_document_views(&mut self) {
        self.focused_spell_issue_idx = None;
        self.focused_spell_issue = None;
        self.sync_active_inline_labels();
        if self.outline_open {
            self.refresh_active_outline();
        }
        self.resubmit_active_spell_job();
    }

    /// Single-owner transition called whenever user navigation switches the active document.
    fn on_active_document_changed(&mut self) {
        self.dismiss_pane_popups();
        self.hovered_block = None;
        self.autocomplete = None;
        self.editor_has_focus = true;
        self.sync_active_document_views();
    }

    /// Drops any `LiveTabModel` whose `TabId` is no longer present in `self.workspace`.
    fn prune_orphaned_tab_models(&mut self) {
        let live: HashSet<TabId> = self
            .workspace
            .pane_ids()
            .into_iter()
            .flat_map(|pid| {
                self.workspace
                    .tabs_of(pid)
                    .unwrap_or(&[])
                    .iter()
                    .map(|t| t.tab_id)
            })
            .collect();
        self.tab_models.retain(|tab_id, _| live.contains(tab_id));
    }

    fn clear_active_block_selection(&self) {
        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(mut tab) = tab_arc.lock()
        {
            tab.selected_blocks.clear();
        }
    }

    fn ensure_image_loaded(
        &mut self,
        raw_path: &str,
        base_dir: Option<&Path>,
    ) -> Option<(u32, u32)> {
        let key = raw_path.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.image_cache.get(key) {
            return Some((cached.width, cached.height));
        }
        let direct = PathBuf::from(key);
        let resolved = if direct.is_file() {
            direct
        } else {
            let dir = base_dir?;
            let joined = dir.join(key);
            if joined.is_file() {
                joined
            } else {
                return None;
            }
        };
        let (w, h) = ::image::image_dimensions(&resolved).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let handle = image::Handle::from_path(resolved);
        self.image_cache.insert(
            key.to_owned(),
            CachedImage {
                handle,
                width: w,
                height: h,
            },
        );
        let mut next_dims = (**self.services.image_dimensions.load()).clone();
        next_dims.insert(key.to_owned(), (w, h));
        self.services.image_dimensions.store(Arc::new(next_dims));
        Some((w, h))
    }

    fn ensure_document_images_loaded(&mut self, doc_id: DocId) {
        let (base_dir, paths) = {
            let Some(open) = self.documents.get(&doc_id) else {
                return;
            };
            let base = open
                .path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            let mut found = Vec::new();
            if let Ok(buf) = open.doc.lock() {
                for idx in 0..buf.block_count() {
                    if let BlockData::Image { ref path, .. } = buf.block(idx).data
                        && !path.trim().is_empty()
                    {
                        found.push(path.trim().to_owned());
                    }
                }
            }
            (base, found)
        };
        for p in paths {
            self.ensure_image_loaded(&p, base_dir.as_deref());
        }
    }

    fn visible_images_for_tab(&self, tab_arc: &Arc<Mutex<LiveTabModel>>) -> Vec<VisibleImageRect> {
        let Ok(tab) = tab_arc.lock() else {
            return Vec::new();
        };
        if (tab.last_drawn_scroll_y - tab.scroll_y).abs() < 0.5 && !tab.visible_images.is_empty() {
            return tab.visible_images.clone();
        }
        let Ok(doc) = tab.doc.lock() else {
            return tab.visible_images.clone();
        };
        let vp_w = tab.last_viewport_width.max(320.0);
        let vp_h = tab.last_viewport_height.max(240.0);
        let measure = self.typo.measure_px.min((vp_w - 96.0).max(240.0));
        let margin_x = ((vp_w - measure) * 0.5).max(48.0);
        let top_pad = 48.0_f64;
        let doc_top = (tab.scroll_y - top_pad).max(0.0);
        let vis = doc.visible_blocks(doc_top, f64::from(vp_h) + 180.0);
        let mut out = Vec::new();
        for idx in vis {
            if let BlockData::Image { ref path, .. } = doc.block(idx).data {
                let key = path.trim();
                if let Some(cached) = self.image_cache.get(key) {
                    let block_y = (doc.block_y_offset(idx) + top_pad - tab.scroll_y) as f32;
                    let (x, y, width, height) = compute_image_display_rect(
                        margin_x,
                        measure,
                        block_y,
                        cached.width,
                        cached.height,
                    );
                    out.push(VisibleImageRect {
                        block_idx: idx,
                        path: key.to_owned(),
                        x,
                        y,
                        width,
                        height,
                    });
                }
            }
        }
        out
    }

    fn run_context_command(&mut self, cmd: EditorCommand, mark_dirty: bool) -> Task<Message> {
        self.context_menu = None;
        self.editor_has_focus = true;
        let pane = self.workspace.focused_pane;
        let Some(tab_entry) = self.workspace.active_tab_of(pane).cloned() else {
            return Task::none();
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return Task::none();
        };
        let mut copied_text: Option<String> = None;
        let mut mutated = false;
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                let before_ver = doc.version();
                if let CommandEffect::CopiedToClipboard(s) = tab.session.execute(&mut doc, cmd) {
                    copied_text = Some(s);
                }
                mutated = doc.version() != before_ver;
                tab.scroll_caret_into_view(&doc);
            }
        }
        let mut tasks = Vec::new();
        if mark_dirty && mutated {
            self.mark_document_dirty(tab_entry.doc_id);
            self.resubmit_active_spell_job();
            tasks.push(self.refresh_document_citations(tab_entry.doc_id, false));
        }
        if let Some(s) = copied_text {
            tasks.push(clipboard::write(s));
        }
        Task::batch(tasks)
    }

    fn handle_document_signal(&mut self, sig: DocumentSignal) -> Task<Message> {
        match sig {
            DocumentSignal::Focused { pane_id } => {
                let target = PaneId(pane_id);
                let pane_changed = self.workspace.focused_pane != target;
                self.workspace.focused_pane = target;
                self.settings_open = false;
                if pane_changed {
                    self.on_active_document_changed();
                } else {
                    self.dismiss_pane_popups();
                    self.editor_has_focus = true;
                    self.sync_active_inline_labels();
                }
                Task::none()
            }

            DocumentSignal::Unfocused { .. } => {
                // Only yield editor focus to the right drawer when a text input is open there
                // (Bookmarks search or Citation metadata editor), not when clicking Outline headings.
                if self.is_right_drawer_open(RightDrawer::AllBookmarks)
                    || self.editing_citation.is_some()
                {
                    self.editor_has_focus = false;
                }
                Task::none()
            }

            DocumentSignal::HoverChanged { pane_id, hovered } => {
                if self.block_drag.is_none()
                    && self.insert_picker.is_none()
                    && self.context_menu.is_none()
                {
                    self.hovered_block = hovered.map(|rect| (PaneId(pane_id), rect));
                }
                Task::none()
            }

            DocumentSignal::CitationHoverChanged { pane_id, hovered } => {
                if !self.settings_open
                    && self.editing_citation.is_none()
                    && self.kill_ring_picker.is_none()
                    && self.block_drag.is_none()
                    && self.insert_picker.is_none()
                    && self.block_menu.is_none()
                    && self.context_menu.is_none()
                {
                    self.hovered_citation = hovered.map(|rect| (PaneId(pane_id), rect));
                    if let Some((_, ref cit)) = self.hovered_citation {
                        let snap = self.search_index.load();
                        let domains: Vec<String> = cit
                            .keys
                            .iter()
                            .filter_map(|k| snap.get_by_key(k).map(BookmarkCitation::domain))
                            .collect();
                        return self.queue_missing_favicons(domains);
                    }
                } else {
                    self.hovered_citation = None;
                }
                Task::none()
            }

            DocumentSignal::BlockDragMoved { window_y, .. } => {
                self.update(Message::BlockDragMove(window_y))
            }

            DocumentSignal::BlockDragReleased { .. } => self.update(Message::BlockDragRelease),

            DocumentSignal::BlockSelectionMenuRequested {
                pane_id,
                anchor_block,
            } => {
                let pid = PaneId(pane_id);
                let pane_changed = self.workspace.focused_pane != pid;
                self.workspace.focused_pane = pid;
                self.insert_picker = None;
                self.context_menu = None;
                self.autocomplete = None;
                if pane_changed {
                    self.sync_active_document_views();
                }
                let anchor_rect = self
                    .workspace
                    .active_tab_of(pid)
                    .and_then(|e| self.tab_models.get(&e.tab_id))
                    .and_then(|arc| arc.lock().ok())
                    .and_then(|t| {
                        t.visible_blocks
                            .iter()
                            .copied()
                            .find(|br| br.block_idx == anchor_block)
                            .or_else(|| {
                                t.visible_blocks
                                    .iter()
                                    .copied()
                                    .find(|br| t.selected_blocks.contains(&br.block_idx))
                            })
                    });
                if let Some(br) = anchor_rect {
                    self.hovered_block = Some((pid, br));
                }
                let (x, y) = anchor_rect
                    .map(|br| ((br.x - 4.0).max(44.0), br.grip_y.max(16.0)))
                    .unwrap_or((120.0, 120.0));
                self.block_menu = Some(BlockMenuState {
                    pane_id: pid,
                    block_idx: anchor_block,
                    x,
                    y,
                });
                Task::none()
            }

            DocumentSignal::BlockSelectionCleared { .. } => {
                self.block_menu = None;
                Task::none()
            }

            DocumentSignal::ViewportChanged { .. } => Task::none(),

            DocumentSignal::ContextMenuRequested {
                pane_id,
                pane_local_x,
                pane_local_y,
                has_selection,
                click_pos,
            } => {
                let pid = PaneId(pane_id);
                let pane_changed = self.workspace.focused_pane != pid;
                self.workspace.focused_pane = pid;
                self.insert_picker = None;
                self.block_menu = None;
                self.autocomplete = None;
                if pane_changed {
                    self.sync_active_document_views();
                }
                let spell_hit = self.lookup_context_spell_hit(pid, click_pos);
                self.context_menu = Some(ContextMenuState {
                    pane_id: pid,
                    x: pane_local_x,
                    y: pane_local_y,
                    has_selection,
                    spell_hit,
                });
                Task::none()
            }

            DocumentSignal::StepSpellingIssue { forward, .. } => {
                self.update(Message::StepSpellingIssue { forward })
            }

            DocumentSignal::ClearSpellFocus { .. } => {
                self.focused_spell_issue = None;
                Task::none()
            }

            DocumentSignal::CloseAutocomplete { .. } => {
                self.autocomplete = None;
                Task::none()
            }

            DocumentSignal::StatusChanged {
                prefix,
                isearch_query,
                ..
            } => {
                self.active_prefix = prefix;
                self.active_isearch = isearch_query;
                Task::none()
            }

            DocumentSignal::CitationTriggerChanged {
                pane_id,
                trigger,
                caret_rect,
            } => {
                if let Some(trig) = trigger {
                    return self.open_or_update_autocomplete(PaneId(pane_id), trig, caret_rect);
                } else {
                    self.autocomplete = None;
                }
                Task::none()
            }

            DocumentSignal::AutocompleteMove { delta, .. } => {
                if let Some(ref mut ac) = self.autocomplete {
                    let total = ac.total_items();
                    if total > 0 {
                        let len = total as isize;
                        ac.selected = (ac.selected as isize + delta).rem_euclid(len) as usize;
                    }
                }
                Task::none()
            }

            DocumentSignal::AcceptCitationAutocomplete { .. } => {
                let idx = self.autocomplete.as_ref().map_or(0, |a| a.selected);
                self.accept_autocomplete(idx)
            }

            DocumentSignal::DocumentMutated {
                doc_id,
                word_count,
                block_count,
                ..
            } => {
                let id = DocId(doc_id);
                let delta_words = self
                    .documents
                    .get(&id)
                    .map_or(0, |open| word_count.saturating_sub(open.word_count));
                if let Some(open) = self.documents.get_mut(&id) {
                    open.word_count = word_count;
                    open.paragraph_count = block_count;
                    open.dirty = true;
                    if let Ok(buf) = open.doc.lock()
                        && let Some((_, hb)) = self.hovered_block
                        && hb.block_idx >= buf.block_count()
                    {
                        self.hovered_block = None;
                    }
                }
                self.record_typed_words(delta_words as u64);
                self.workspace.update_doc_meta(id, None, true);
                self.refresh_document_citations(id, false)
            }

            DocumentSignal::AppCommand { pane_id, command } => {
                let pid = PaneId(pane_id);
                match command {
                    EditorCommand::SaveFile => {
                        self.save_active_document(false);
                    }
                    EditorCommand::SaveFileAs => {
                        self.save_active_document(true);
                    }
                    EditorCommand::OpenFile => {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Folio & Markdown", &["folio", "md", "markdown", "txt"])
                            .pick_file()
                        {
                            return self.open_path_in_pane(pid, path);
                        }
                    }
                    EditorCommand::NewTab => {
                        return self.update(Message::NewTabInPane(pid));
                    }
                    EditorCommand::SplitPaneBelow => {
                        self.split_pane_sharing_active_doc(pid, SplitAxis::Horizontal);
                    }
                    EditorCommand::SplitPaneRight => {
                        self.split_pane_sharing_active_doc(pid, SplitAxis::Vertical);
                    }
                    EditorCommand::ClosePane => {
                        if self.workspace.close_pane(pid) {
                            self.prune_orphaned_tab_models();
                            self.on_active_document_changed();
                        }
                    }
                    EditorCommand::KeepOnlyPane => {
                        self.workspace.keep_only_pane(pid);
                        self.prune_orphaned_tab_models();
                        self.on_active_document_changed();
                    }
                    EditorCommand::FocusNextPane => {
                        let prev = self.workspace.focused_pane;
                        let next = self.workspace.focus_next_pane();
                        if next != prev {
                            self.on_active_document_changed();
                        } else {
                            self.sync_active_inline_labels();
                        }
                    }
                    EditorCommand::NextTab => {
                        if self.workspace.cycle_next_tab(pid) {
                            self.on_active_document_changed();
                        } else {
                            self.sync_active_inline_labels();
                        }
                    }
                    EditorCommand::CloseTab => {
                        if let Some(tabs) = self.workspace.tabs_of(pid)
                            && !tabs.is_empty()
                            && let Some(active) = self.workspace.active_tab_of(pid).cloned()
                            && let Some(idx) = tabs.iter().position(|t| t.tab_id == active.tab_id)
                        {
                            return self.update(Message::CloseTab(pid, idx));
                        }
                    }
                    EditorCommand::ToggleCitationsDrawer => {
                        return self.update(Message::ToggleDrawer(RightDrawer::DocumentCitations));
                    }
                    EditorCommand::ToggleBookmarksDrawer => {
                        return self.update(Message::ToggleDrawer(RightDrawer::AllBookmarks));
                    }
                    EditorCommand::ToggleOutlineDrawer => {
                        return self.update(Message::ToggleOutline);
                    }
                    EditorCommand::ToggleFocusDimming => {
                        return self.update(Message::CycleFocusDimming);
                    }
                    EditorCommand::ToggleTypewriterScroll => {
                        return self.update(Message::ToggleTypewriter);
                    }
                    EditorCommand::BrowseKillRing => {
                        self.editor_has_focus = false;
                        self.kill_ring_picker = Some(KillRingPickerState {
                            pane_id: pid,
                            query: String::new(),
                        });
                        return operation::focus(Id::new("kill-ring-search"));
                    }
                    _ => {}
                }
                Task::none()
            }
        }
    }

    fn open_or_update_autocomplete(
        &mut self,
        pane_id: PaneId,
        trigger: CitationTrigger,
        caret_rect: Rect,
    ) -> Task<Message> {
        let snap = self.search_index.load();
        let mut manual_link = None;
        let mut exact_url_match = false;
        let mut domains: Vec<String> = Vec::new();
        let hits: Vec<SearchHit> = if let Some(parsed) = parse_manual_citation_url(&trigger.query) {
            domains.push(parsed.domain.clone());
            if let Some(exact_hit) = snap.hit_by_url(&parsed.url) {
                exact_url_match = true;
                let mut combined = Vec::with_capacity(6);
                let exact_key = exact_hit.cite_key.clone();
                combined.push(exact_hit);
                for h in snap.search(&parsed.domain, 5) {
                    if h.cite_key != exact_key && combined.len() < 5 {
                        combined.push(h);
                    }
                }
                combined
            } else {
                let preview = snap.build_manual_record(&parsed);
                let related = snap.search(&parsed.domain, 4);
                manual_link = Some(ManualAutocompleteEntry {
                    link: parsed,
                    preview_cite_key: preview.cite_key,
                });
                related
            }
        } else {
            snap.search(&trigger.query, 6)
        };

        for h in &hits {
            domains.push(h.domain.clone());
        }
        self.autocomplete = Some(AutocompleteState {
            pane_id,
            trigger,
            caret_rect,
            manual_link,
            hits,
            exact_url_match,
            selected: 0,
        });
        self.queue_missing_favicons(domains)
    }

    fn accept_autocomplete(&mut self, item_idx: usize) -> Task<Message> {
        let Some(ac) = self.autocomplete.take() else {
            return Task::none();
        };

        let mut added_domain: Option<String> = None;
        let mut enrich_doi: Option<String> = None;
        let mut force_enrich = false;

        let cite_key = if let Some(ref manual) = ac.manual_link
            && item_idx == 0
        {
            let snap = self.search_index.load();
            if let Some(existing) = snap.get_by_url(&manual.link.url) {
                existing.cite_key.clone()
            } else {
                let record = snap.build_manual_record(&manual.link);
                let key = record.cite_key.clone();
                enrich_doi = record.doi.clone();
                added_domain = Some(manual.link.domain.clone());
                force_enrich = true;

                let updated_idx = snap.with_added_entry(record.clone());
                self.search_index.store(Arc::new(updated_idx));
                let _ = self
                    .store_writer
                    .send(StoreWriteOp::InsertManualCitation(Box::new(record)));
                self.status_toast = format!("Added & cited @{key} (fetching metadata...)");
                key
            }
        } else {
            let hit_idx = item_idx.saturating_sub(ac.manual_offset());
            let Some(hit) = ac.hits.get(hit_idx) else {
                return Task::none();
            };
            hit.cite_key.clone()
        };

        let Some(tab_entry) = self.workspace.active_tab_of(ac.pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return Task::none();
        };

        let replacement = format!("[@{cite_key}]");
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                let b_idx = ac
                    .trigger
                    .block_idx
                    .min(doc.block_count().saturating_sub(1));
                let b_len = doc.block_text_len(b_idx);
                let start = DocPos::new(b_idx, ac.trigger.replace_range.start.min(b_len));
                let end = DocPos::new(b_idx, ac.trigger.replace_range.end.min(b_len));
                let cursor_before = tab.session.cursor;
                let out = doc.replace_range(start..end, &replacement, cursor_before);
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
            }
        }

        self.mark_document_dirty(tab_entry.doc_id);
        let mut tasks = vec![self.refresh_document_citations(tab_entry.doc_id, true)];
        if force_enrich {
            tasks.push(self.spawn_enrichment(&cite_key, enrich_doi));
        } else {
            tasks.push(self.maybe_enrich_on_first_cite(&cite_key));
        }
        if let Some(domain) = added_domain {
            tasks.push(self.queue_missing_favicons(vec![domain]));
            if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                tasks.push(self.refresh_bookmarks_drawer_cache());
            }
        }
        Task::batch(tasks)
    }

    fn insert_citation_at_active_cursor(&mut self, cite_key: &str) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return Task::none();
        };

        let insertion = format!("[@{cite_key}]");
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                tab.session.insert_text(&mut doc, &insertion);
            }
        }
        self.mark_document_dirty(tab_entry.doc_id);
        let cite_task = self.refresh_document_citations(tab_entry.doc_id, true);
        let enrich_task = self.maybe_enrich_on_first_cite(cite_key);
        Task::batch([cite_task, enrich_task])
    }

    fn maybe_enrich_on_first_cite(&mut self, cite_key: &str) -> Task<Message> {
        let needs_enrich = self
            .search_index
            .load()
            .get_by_key(cite_key)
            .is_some_and(|c| !c.enriched);
        if needs_enrich {
            self.spawn_enrichment(cite_key, None)
        } else {
            Task::none()
        }
    }

    fn spawn_cloud_sync(&mut self) -> Task<Message> {
        if self.cloud_sync_in_flight {
            return Task::none();
        }
        let Some(mut creds) = self.sync_creds.clone() else {
            return Task::none();
        };
        self.cloud_sync_in_flight = true;
        let client = self.http_client.clone();
        Task::perform(
            async move {
                match sync_cloud_collections(&client, &mut creds).await {
                    Ok(batch) => Ok((creds, batch)),
                    Err(e) => Err(e.to_string()),
                }
            },
            Message::CloudSyncFinished,
        )
    }

    fn queue_missing_favicons(&mut self, domains: Vec<String>) -> Task<Message> {
        let mut tasks = Vec::new();
        for raw_dom in domains {
            if tasks.len() >= 12 {
                break;
            }
            let dom = normalize_domain(&raw_dom);
            if dom.is_empty()
                || self.favicon_handles.contains_key(&dom)
                || self.favicon_fetching.contains(&dom)
                || self.favicon_missing.contains(&dom)
            {
                continue;
            }
            self.favicon_fetching.insert(dom.clone());
            let client = self.favicon_client.clone();
            tasks.push(Task::perform(
                async move {
                    let png = fetch_domain_favicon(&client, &dom).await.ok().flatten();
                    (dom, png)
                },
                |(dom, png)| Message::FaviconFetched(dom, png),
            ));
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    fn refresh_bookmarks_drawer_cache(&mut self) -> Task<Message> {
        let snap = self.search_index.load();
        let hits = snap.search_filtered(
            &self.bookmarks_query,
            self.library_filter,
            (self.bookmarks_page + 1) * BOOKMARKS_PAGE_SIZE,
        );
        let start = self.bookmarks_page * BOOKMARKS_PAGE_SIZE;
        let page_hits: Vec<SearchHit> = hits
            .into_iter()
            .skip(start)
            .take(BOOKMARKS_PAGE_SIZE)
            .collect();
        let domains: Vec<String> = page_hits.iter().map(|h| h.domain.clone()).collect();
        self.bookmarks_page_hits = page_hits;
        self.queue_missing_favicons(domains)
    }

    fn view_domain_icon(&self, domain: &str) -> Element<'_, Message> {
        let p = self.theme.palette();
        if let Some(handle) = self.favicon_handles.get(domain) {
            return container(
                image(handle.clone())
                    .width(Length::Fixed(16.0))
                    .height(Length::Fixed(16.0)),
            )
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(18.0))
            .center_x(Length::Fixed(18.0))
            .center_y(Length::Fixed(18.0))
            .into();
        }
        // Crisp deterministic monogram fallback when no favicon is cached yet.
        let initial = domain
            .chars()
            .find(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_else(|| "·".into());
        let hash: u32 = domain.bytes().fold(2166136261u32, |acc, b| {
            acc.wrapping_mul(16777619) ^ u32::from(b)
        });
        let palette_tints = [
            [0.24, 0.45, 0.78, 0.16],
            [0.18, 0.56, 0.44, 0.16],
            [0.68, 0.42, 0.18, 0.16],
            [0.54, 0.34, 0.72, 0.16],
            [0.64, 0.28, 0.36, 0.16],
        ];
        let tint = palette_tints[(hash as usize) % palette_tints.len()];
        container(text(initial).size(10.0).color(rgba(p.ink)))
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(18.0))
            .center_x(Length::Fixed(18.0))
            .center_y(Length::Fixed(18.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(tint))),
                border: Border {
                    color: rgba(p.border),
                    width: 0.75,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            })
            .into()
    }

    fn spawn_enrichment(&mut self, cite_key: &str, doi_override: Option<String>) -> Task<Message> {
        let info = self
            .search_index
            .load()
            .get_by_key(cite_key)
            .map(|c| (c.url.clone(), c.doi.clone()));
        let Some((url, stored_doi)) = info else {
            return Task::none();
        };
        let effective_doi = doi_override.or(stored_doi);
        let client = self.http_client.clone();
        let key_owned = cite_key.to_owned();
        self.status_toast = format!("Enriching metadata for @{cite_key}...");
        Task::perform(
            async move {
                let res = fetch_citation_metadata(&client, &url, effective_doi.as_deref())
                    .await
                    .map_err(|e| e.to_string());
                (key_owned, res)
            },
            |(cite_key, result)| Message::EnrichmentFinished { cite_key, result },
        )
    }

    /// Checks whether `doc_id`'s citations changed using O(C log B) `BlockSumTree` pruning.
    /// When work is needed, offloads Hayagriva CSL formatting and SQLite usage recording
    /// completely off the UI thread so typing, block creation, and scrolling never stall.
    fn refresh_document_citations(&mut self, doc_id: DocId, force_reformat: bool) -> Task<Message> {
        let outline_open = self.outline_open;
        let (usage_tag, occs, seq, style, placement) = {
            let Some(open) = self.documents.get_mut(&doc_id) else {
                return Task::none();
            };
            let usage_tag = open.usage_tag();
            let Ok(buf) = open.doc.lock() else {
                return Task::none();
            };
            open.word_count = buf.total_words();
            open.paragraph_count = buf.non_empty_block_count();
            if outline_open {
                open.headings = extract_headings(&buf);
            }
            // `extract_document_citations` prunes uncited SumTree subtrees in O(C log B).
            let occs = extract_document_citations(&buf);
            let bib_count = buf.bibliography_entry_count();
            let same_items = citation_items_equal(&occs, &open.citations);
            let bib_matches = bib_count == open.formatted.entries.len();
            if !force_reformat && same_items && bib_matches {
                open.citations = occs;
                return Task::none();
            }
            open.citation_job_seq = open.citation_job_seq.wrapping_add(1);
            (
                usage_tag,
                occs,
                open.citation_job_seq,
                open.citation_style,
                open.placement,
            )
        };

        let keys: Vec<String> = occs
            .iter()
            .flat_map(|o| o.items.iter().map(|i| i.key.clone()))
            .collect();
        let _ = self.store_writer.send(StoreWriteOp::RecordDocUsages {
            doc_tag: usage_tag,
            keys,
        });

        // Fast empty case: no Hayagriva work needed, reconcile directly in ~microseconds.
        if occs.is_empty() {
            self.apply_formatted_citations(
                doc_id,
                seq,
                occs,
                FormattedDocumentCitations::default(),
            );
            return Task::none();
        }

        let snap = self.search_index.load_full();

        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let library_map = snap.collect_by_keys(
                        occs.iter()
                            .flat_map(|o| o.items.iter().map(|i| i.key.as_str())),
                    );
                    let formatted =
                        format_document_citations(&occs, &library_map, style, placement);
                    (occs, formatted)
                })
                .await
                .unwrap_or_else(|_| (Vec::new(), FormattedDocumentCitations::default()))
            },
            move |(occs, formatted)| Message::CitationsFormatted {
                doc_id,
                seq,
                occs,
                formatted,
            },
        )
    }

    /// Synchronous lock-free citation reconciliation used ONLY right before explicit user
    /// Save/Export file writes so the written file always reflects the latest edits.
    fn ensure_citations_formatted_sync(&mut self, doc_id: DocId) {
        let (occs, seq, style, placement) = {
            let Some(open) = self.documents.get_mut(&doc_id) else {
                return;
            };
            let Ok(buf) = open.doc.lock() else {
                return;
            };
            let occs = extract_document_citations(&buf);
            let bib_count = buf.bibliography_entry_count();
            if citation_items_equal(&occs, &open.citations)
                && bib_count == open.formatted.entries.len()
            {
                return;
            }
            open.citation_job_seq = open.citation_job_seq.wrapping_add(1);
            (
                occs,
                open.citation_job_seq,
                open.citation_style,
                open.placement,
            )
        };
        let snap = self.search_index.load();
        let library_map = snap.collect_by_keys(
            occs.iter()
                .flat_map(|o| o.items.iter().map(|i| i.key.as_str())),
        );
        let formatted = format_document_citations(&occs, &library_map, style, placement);
        self.apply_formatted_citations(doc_id, seq, occs, formatted);
    }

    fn apply_formatted_citations(
        &mut self,
        doc_id: DocId,
        seq: u64,
        occs: Vec<CitationOccurrence>,
        formatted: FormattedDocumentCitations,
    ) {
        let outline_open = self.outline_open;
        let (bib_changed, block_count_after) = {
            let Some(open) = self.documents.get_mut(&doc_id) else {
                return;
            };
            if seq != open.citation_job_seq {
                return;
            }
            let specs = formatted.bibliography_specs();
            let (changed, count) = if let Ok(mut buf) = open.doc.lock() {
                let changed = reconcile_bibliography(&mut buf, &formatted.heading_title, &specs);
                open.word_count = buf.total_words();
                open.paragraph_count = buf.non_empty_block_count();
                if outline_open {
                    open.headings = extract_headings(&buf);
                }
                (changed, buf.block_count())
            } else {
                (false, 0)
            };
            open.citations = occs;
            open.formatted = formatted;
            (changed, count)
        };

        if bib_changed {
            for tab_arc in self.tab_models.values() {
                if let Ok(mut tab) = tab_arc.lock()
                    && tab.doc_id == doc_id.0
                {
                    let doc_arc = Arc::clone(&tab.doc);
                    if let Ok(buf) = doc_arc.lock() {
                        tab.session.cursor = buf.clamp_pos(tab.session.cursor);
                        if let Some(mark) = tab.session.mark {
                            tab.session.mark = Some(buf.clamp_pos(mark));
                        }
                        tab.selected_blocks.retain(|&idx| idx < buf.block_count());
                    }
                }
            }
            if let Some((_, hb)) = self.hovered_block
                && hb.block_idx >= block_count_after
            {
                self.hovered_block = None;
            }
        }

        self.sync_document_inline_labels(doc_id);
    }

    fn reformat_all_open_documents(&mut self) -> Task<Message> {
        let doc_ids: Vec<DocId> = self.documents.keys().copied().collect();
        let mut tasks = Vec::with_capacity(doc_ids.len());
        for id in doc_ids {
            tasks.push(self.refresh_document_citations(id, true));
        }
        Task::batch(tasks)
    }

    fn sync_active_inline_labels(&self) {
        if let Some(doc_id) = self.active_doc_id() {
            self.sync_document_inline_labels(doc_id);
        }
    }

    fn sync_document_inline_labels(&self, doc_id: DocId) {
        let Some(doc) = self.documents.get(&doc_id) else {
            return;
        };
        let mut map = HashMap::new();
        for (occ, label) in doc.citations.iter().zip(doc.formatted.inline_labels.iter()) {
            let full_sig: String = occ
                .items
                .iter()
                .map(|i| match &i.locator {
                    Some(loc) => format!("{}@{loc}", i.key),
                    None => i.key.clone(),
                })
                .collect::<Vec<_>>()
                .join(";");
            map.insert(full_sig, label.clone());
            let key_sig: String = occ
                .items
                .iter()
                .map(|i| i.key.as_str())
                .collect::<Vec<_>>()
                .join(";");
            map.entry(key_sig).or_insert_with(|| label.clone());
        }
        let has_labels = !map.is_empty();
        let mut all_docs = (**self.services.inline_citation_labels.load()).clone();
        all_docs.insert(doc_id.0, Arc::new(map));
        self.services
            .inline_citation_labels
            .store(Arc::new(all_docs));
        self.services.labels_epoch.fetch_add(1, Ordering::Relaxed);
        if self.active_doc_id() == Some(doc_id) {
            self.sync_active_cited_authors(doc);
            if has_labels {
                self.resubmit_active_convergence();
            }
        }
    }

    fn sync_active_cited_authors(&self, doc: &OpenDocument) {
        let mut authors = HashSet::new();
        if !doc.citations.is_empty() {
            let snap = self.search_index.load();
            let cited_map = snap.collect_by_keys(
                doc.citations
                    .iter()
                    .flat_map(|occ| occ.items.iter().map(|i| i.key.as_str())),
            );
            for rec in cited_map.values() {
                for author in &rec.authors {
                    for raw_tok in author.split(|c: char| !c.is_alphabetic() && c != '-') {
                        let trimmed = raw_tok.trim_matches('-');
                        if trimmed.chars().count() >= 2 {
                            authors.insert(trimmed.to_lowercase());
                        }
                    }
                }
            }
        }
        let current = self.services.spell_cited_authors.load();
        if *current.as_ref() != authors {
            self.services.spell_cited_authors.store(Arc::new(authors));
            self.services
                .spell_dict_epoch
                .fetch_add(1, Ordering::AcqRel);
            self.resubmit_active_spell_job();
        }
    }

    fn suggest_for_word(&self, word: &str, max_results: usize) -> Vec<String> {
        let personal = self.services.spell_personal.load();
        let ignore = self.services.spell_ignore.load();
        let authors = self.services.spell_cited_authors.load();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        self.services.spell_dict.suggest(word, max_results, &ctx)
    }

    fn lookup_context_spell_hit(
        &self,
        pane_id: PaneId,
        click_pos: DocPos,
    ) -> Option<ContextSpellHit> {
        if !self.spellcheck_enabled || self.services.spell_dict.is_empty() {
            return None;
        }
        let tab_entry = self.workspace.active_tab_of(pane_id)?;
        let tab_arc = self.tab_models.get(&tab_entry.tab_id)?;
        let tab = tab_arc.lock().ok()?;
        let doc = tab.doc.lock().ok()?;
        if click_pos.block >= doc.block_count() {
            return None;
        }
        let block_gen = doc.block(click_pos.block).generation;
        let epoch = self.services.spell_dict_epoch.load(Ordering::Acquire);
        let spans = self.services.spell_cache.block_spans(block_gen, epoch)?;
        let hit = spans.iter().find(|s| {
            s.raw_range.start <= click_pos.offset && click_pos.offset <= s.raw_range.end
        })?;
        let suggestions = self.suggest_for_word(&hit.word, 5);
        Some(ContextSpellHit {
            block: click_pos.block,
            raw_range: hit.raw_range.clone(),
            word: hit.word.clone(),
            suggestions,
        })
    }

    fn resubmit_active_spell_job(&self) {
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let Ok(tab) = tab_arc.lock() else {
            return;
        };
        let Ok(doc) = tab.doc.lock() else {
            return;
        };
        let total = doc.block_count();
        let vp = if let (Some(first), Some(last)) =
            (tab.visible_blocks.first(), tab.visible_blocks.last())
        {
            first.block_idx..(last.block_idx + 1).min(total)
        } else {
            let cur = doc.clamp_pos(tab.session.cursor).block;
            cur.saturating_sub(10)..(cur + 30).min(total)
        };
        self.services
            .submit_spell_job(doc.snapshot(), vp, self.spellcheck_enabled);
    }

    fn reconcile_focused_spell_issue(&mut self) {
        let issues = self.services.spell_cache.doc_issues();
        if issues.is_empty() {
            self.focused_spell_issue_idx = None;
            self.focused_spell_issue = None;
            return;
        }
        if let Some(idx) = self.focused_spell_issue_idx {
            let clamped = idx.min(issues.len() - 1);
            self.focused_spell_issue_idx = Some(clamped);
            if self.focused_spell_issue.is_some() {
                let it = &issues[clamped];
                self.focused_spell_issue = Some((it.block, it.raw_range.clone()));
            }
        }
    }

    fn focus_spelling_issue(&mut self, idx: usize) -> Task<Message> {
        let issues = self.services.spell_cache.doc_issues();
        if idx >= issues.len() {
            return Task::none();
        }
        let issue = issues[idx].clone();
        self.focused_spell_issue_idx = Some(idx);
        self.focused_spell_issue = Some((issue.block, issue.raw_range.clone()));

        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(mut tab) = tab_arc.lock()
        {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(doc) = doc_arc.lock()
                && issue.block < doc.block_count()
            {
                tab.session.cursor = doc.clamp_pos(DocPos::new(issue.block, issue.raw_range.end));
                tab.session.clear_selection();
                tab.active_word_ghost = None;
                let vh = f64::from(tab.last_viewport_height.max(160.0));
                let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
                let target_y = doc.block_y_offset(issue.block) - vh * 0.28;
                tab.scroll_y = target_y.clamp(0.0, max_scroll);
            }
        }

        if self.is_right_drawer_open(RightDrawer::Spelling) {
            let minimap = self.services.spell_cache.minimap();
            if let Some(pill_y) = focused_issue_minimap_y(&minimap, &issues, idx, 290.0) {
                return operation::scroll_to(
                    Id::new("spelling-minimap-scroll"),
                    scrollable::AbsoluteOffset {
                        x: Some(0.0),
                        y: Some((pill_y - 120.0).max(0.0)),
                    },
                );
            }
        }
        Task::none()
    }

    fn create_untitled_document(&mut self) -> DocId {
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;
        let title = format!("Untitled-{}.folio", id.0);
        let buf = DocumentBuffer::from_markdown("# Untitled\n\n");
        let words = buf.total_words();
        let paragraphs = buf.non_empty_block_count();
        let headings = extract_headings(&buf);
        let outline_version = buf.version();
        self.documents.insert(
            id,
            OpenDocument {
                id,
                path: None,
                title,
                doc: Arc::new(Mutex::new(buf)),
                dirty: false,
                word_count: words,
                paragraph_count: paragraphs,
                citations: Vec::new(),
                formatted: FormattedDocumentCitations::default(),
                headings,
                outline_version,
                citation_job_seq: 0,
                citation_style: self.citation_style,
                placement: self.placement,
                has_custom_citation_settings: false,
            },
        );
        id
    }

    fn open_path_in_pane(&mut self, pane_id: PaneId, path: PathBuf) -> Task<Message> {
        let Ok(contents) = fs::read_to_string(&path) else {
            self.status_toast = format!("Could not read {}", path.display());
            return Task::none();
        };
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.folio")
            .to_owned();
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;

        let buf = load_document_from_text(Some(&path), &contents);
        let words = buf.total_words();
        let paragraphs = buf.non_empty_block_count();
        let headings = extract_headings(&buf);
        let outline_version = buf.version();
        let cites = extract_document_citations(&buf);
        self.submit_convergence_snapshot(buf.snapshot(), ConvergenceScope::OnlyUnmeasured);
        let arc = Arc::new(Mutex::new(buf));

        let has_custom_citation_settings = self.document_citations.contains_key(&path);
        let cite_cfg =
            self.document_citations
                .get(&path)
                .copied()
                .unwrap_or(DocumentCitationSettings {
                    citation_style: self.citation_style,
                    placement: self.placement,
                });

        self.documents.insert(
            id,
            OpenDocument {
                id,
                path: Some(path.clone()),
                title: title.clone(),
                doc: Arc::clone(&arc),
                dirty: false,
                word_count: words,
                paragraph_count: paragraphs,
                citations: cites,
                formatted: FormattedDocumentCitations::default(),
                headings,
                outline_version,
                citation_job_seq: 0,
                citation_style: cite_cfg.citation_style,
                placement: cite_cfg.placement,
                has_custom_citation_settings,
            },
        );

        if let Some(tab_id) = self.workspace.open_tab_in_pane(pane_id, id, &title) {
            self.tab_models.insert(
                tab_id,
                Arc::new(Mutex::new(LiveTabModel::new(id.0, arc, self.keymap_mode))),
            );
        }
        self.ensure_document_images_loaded(id);
        self.focused_spell_issue_idx = None;
        self.focused_spell_issue = None;
        self.resubmit_active_spell_job();
        self.record_recent_file(path.clone());
        self.status_toast = format!("Opened {} ({words} words)", path.display());
        self.refresh_document_citations(id, true)
    }

    fn on_right_drawer_activated(&mut self, drawer: RightDrawer) -> Task<Message> {
        match drawer {
            RightDrawer::AllBookmarks => {
                self.editor_has_focus = false;
                let fav_task = self.refresh_bookmarks_drawer_cache();
                Task::batch([operation::focus(Id::new("bookmarks-search")), fav_task])
            }
            RightDrawer::Spelling => {
                self.resubmit_active_spell_job();
                self.editor_has_focus = true;
                Task::none()
            }
            RightDrawer::DocumentCitations => {
                self.editor_has_focus = true;
                Task::none()
            }
        }
    }

    fn split_pane_sharing_active_doc(&mut self, pane_id: PaneId, axis: SplitAxis) {
        let Some(active) = self.workspace.active_tab_of(pane_id).cloned() else {
            return;
        };
        let Some(open) = self.documents.get(&active.doc_id) else {
            return;
        };
        let doc_arc = Arc::clone(&open.doc);
        let title = open.title.clone();
        let dirty = open.dirty;
        if let Some((_new_pane, new_tab)) =
            self.workspace
                .split_pane(pane_id, axis, active.doc_id, title)
        {
            if dirty {
                self.workspace.update_doc_meta(active.doc_id, None, true);
            }
            self.tab_models.insert(
                new_tab,
                Arc::new(Mutex::new(LiveTabModel::new(
                    active.doc_id.0,
                    doc_arc,
                    self.keymap_mode,
                ))),
            );
        }
    }

    fn save_active_document(&mut self, force_dialog: bool) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        // Ensure derived bibliography blocks stay reconciled right before saving.
        self.ensure_citations_formatted_sync(doc_id);

        let target_path = {
            let Some(open) = self.documents.get(&doc_id) else {
                return;
            };
            if !force_dialog && let Some(ref p) = open.path {
                Some(p.clone())
            } else {
                let mut dialog = rfd::FileDialog::new()
                    .set_file_name(&open.title)
                    .add_filter("Folio Document", &["folio"])
                    .add_filter("Markdown", &["md"]);
                if let Some(parent) = open.path.as_ref().and_then(|p| p.parent()) {
                    dialog = dialog.set_directory(parent);
                }
                dialog.save_file()
            }
        };
        let Some(path) = target_path else {
            return;
        };
        let _ = self.write_document_to_path(doc_id, path);
    }

    fn write_document_to_path(&mut self, doc_id: DocId, path: PathBuf) -> Result<(), String> {
        let is_md = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt"));
        let content = self
            .documents
            .get(&doc_id)
            .and_then(|open| {
                open.doc.lock().ok().map(|b| {
                    if is_md {
                        b.to_markdown()
                    } else {
                        b.to_folio_json().unwrap_or_else(|_| b.to_markdown())
                    }
                })
            })
            .unwrap_or_default();
        match fs::write(&path, content) {
            Ok(()) => {
                let new_title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Document.folio")
                    .to_owned();
                let custom_cite_cfg = if let Some(open) = self.documents.get_mut(&doc_id) {
                    open.path = Some(path.clone());
                    open.title = new_title.clone();
                    open.dirty = false;
                    if open.has_custom_citation_settings {
                        Some(DocumentCitationSettings {
                            citation_style: open.citation_style,
                            placement: open.placement,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(cfg) = custom_cite_cfg {
                    self.document_citations.insert(path.clone(), cfg);
                }
                self.workspace
                    .update_doc_meta(doc_id, Some(&new_title), false);
                self.record_recent_file(path.clone());
                self.status_toast = format!("Saved {}", path.display());
                Ok(())
            }
            Err(err) => {
                self.status_toast = format!("Save failed: {err}");
                Err(err.to_string())
            }
        }
    }

    fn export_active(&mut self, fmt: ExportFormat) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        self.ensure_citations_formatted_sync(doc_id);
        let Some(doc) = self.documents.get(&doc_id) else {
            return;
        };
        let stem = doc
            .title
            .trim_end_matches(".folio")
            .trim_end_matches(".markdown")
            .trim_end_matches(".md");
        let default_name = format!("{stem}.{}", fmt.ext);
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter(fmt.label, &[fmt.ext])
            .save_file()
        else {
            return;
        };

        let doc_citations = self.active_document_citation_records();
        let output = match fmt.ext {
            "md" => {
                let Ok(buf) = doc.doc.lock() else {
                    return;
                };
                export_markdown(&buf, &doc.formatted)
            }
            "bib" => export_bibtex(&doc_citations),
            "json" => export_csl_json(&doc_citations),
            "yaml" => export_hayagriva_yaml(&doc_citations),
            "html" => {
                let Ok(buf) = doc.doc.lock() else {
                    return;
                };
                export_html(&buf, &doc.formatted, &doc.title)
            }
            _ => return,
        };

        match fs::write(&path, output) {
            Ok(()) => self.status_toast = format!("Exported {} to {}", fmt.label, path.display()),
            Err(e) => self.status_toast = format!("Export failed: {e}"),
        }
    }

    fn mark_document_dirty(&mut self, doc_id: DocId) {
        let mut delta = 0usize;
        if let Some(open) = self.documents.get_mut(&doc_id) {
            open.dirty = true;
            if let Ok(buf) = open.doc.lock() {
                let new_words = buf.total_words();
                delta = new_words.saturating_sub(open.word_count);
                open.word_count = new_words;
                open.paragraph_count = buf.non_empty_block_count();
            }
        }
        self.record_typed_words(delta as u64);
        self.workspace.update_doc_meta(doc_id, None, true);
        if self.active_doc_id() == Some(doc_id) {
            self.resubmit_active_spell_job();
        }
    }

    fn record_typed_words(&mut self, delta: u64) {
        if delta == 0 {
            return;
        }
        self.words_typed_today = self.words_typed_today.saturating_add(delta);
        let _ = self.store_writer.send(StoreWriteOp::AddWords(delta));
    }

    fn submit_convergence_snapshot(
        &self,
        snapshot: folio_core::DocumentSnapshot,
        scope: ConvergenceScope,
    ) {
        let pane_w = self
            .active_tab_model()
            .and_then(|t| t.try_lock().ok().map(|m| m.last_viewport_width))
            .filter(|&w| w > 240.0)
            .unwrap_or(1280.0);
        let active_doc_id = self.active_doc_id().map_or(0, |d| d.0);
        self.height_worker.submit_job(ConvergenceJob {
            snapshot,
            config: clamped_frame_typography(&self.typo, pane_w),
            citation_labels: self.services.citation_labels_for_doc(active_doc_id),
            labels_epoch: self.services.labels_epoch.load(Ordering::Relaxed),
            scope,
        });
    }

    fn resubmit_active_convergence(&self) {
        if let Some(open) = self.active_document()
            && let Ok(buf) = open.doc.lock()
        {
            self.submit_convergence_snapshot(buf.snapshot(), ConvergenceScope::AllBlocks);
        }
    }

    fn active_doc_id(&self) -> Option<DocId> {
        self.workspace
            .active_tab_of(self.workspace.focused_pane)
            .map(|t| t.doc_id)
    }

    fn active_document(&self) -> Option<&OpenDocument> {
        self.documents.get(&self.active_doc_id()?)
    }

    fn active_tab_model(&self) -> Option<Arc<Mutex<LiveTabModel>>> {
        let tab = self.workspace.active_tab_of(self.workspace.focused_pane)?;
        self.tab_models.get(&tab.tab_id).cloned()
    }

    fn active_document_citation_records(&self) -> Vec<BookmarkCitation> {
        let Some(doc) = self.active_document() else {
            return Vec::new();
        };
        let snap = self.search_index.load();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for occ in &doc.citations {
            for tok in &occ.items {
                if seen.insert(tok.key.clone())
                    && let Some(cite) = snap.get_by_key(&tok.key)
                {
                    out.push(cite.clone());
                }
            }
        }
        out
    }

    // =========================================================================
    // View rendering
    // =========================================================================

    pub fn view(&self) -> Element<'_, Message> {
        let palette = self.theme.palette();

        let workspace_view = self.view_pane_node(&self.workspace.root);
        let center_col = column![
            self.view_center_titlebar(),
            hairline_h(palette.border),
            container(workspace_view)
                .id(Id::new("workspace-root"))
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        let mut main_row = row![].height(Length::Fill).width(Length::Fill);

        if self.outline_open {
            main_row = main_row
                .push(self.view_outline_sidebar())
                .push(hairline_v(palette.border));
        }

        main_row = main_row.push(center_col);

        if self.right_panel_open {
            main_row = main_row
                .push(hairline_v(palette.border))
                .push(self.view_right_inspector(self.right_drawer_tab));
        }

        let root_col = column![main_row, hairline_h(palette.border), self.view_status_hud()];

        let base: Element<'_, Message> = container(root_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| flat_surface(palette.paper))
            .into();

        let mut layers = stack![base];

        if !self.window_maximized {
            layers = layers.push(self.view_window_resize_handles());
        }

        if self.file_menu_open {
            layers = layers.push(self.view_file_menu());
        }

        if self.settings_open {
            layers = layers.push(self.view_settings_popover());
        }

        if let Some(ref ed) = self.editing_citation {
            layers = layers.push(self.view_citation_editor_modal(ed));
        }

        if let Some(ref picker) = self.kill_ring_picker {
            layers = layers.push(self.view_kill_ring_picker(picker));
        }

        layers.into()
    }

    fn view_window_resize_handles(&self) -> Element<'_, Message> {
        let edge_bar = |dir: window::Direction,
                        w: Length,
                        h: Length,
                        cursor: mouse::Interaction|
         -> Element<'_, Message> {
            mouse_area(space::horizontal().width(w).height(h))
                .interaction(cursor)
                .on_press(Message::WindowDragResize(dir))
                .into()
        };

        let top_row = row![
            edge_bar(
                window::Direction::NorthWest,
                Length::Fixed(8.0),
                Length::Fixed(3.0),
                mouse::Interaction::ResizingDiagonallyDown,
            ),
            edge_bar(
                window::Direction::North,
                Length::Fill,
                Length::Fixed(3.0),
                mouse::Interaction::ResizingVertically,
            ),
            edge_bar(
                window::Direction::NorthEast,
                Length::Fixed(8.0),
                Length::Fixed(3.0),
                mouse::Interaction::ResizingDiagonallyUp,
            ),
        ]
        .width(Length::Fill);

        let bottom_row = row![
            edge_bar(
                window::Direction::SouthWest,
                Length::Fixed(8.0),
                Length::Fixed(5.0),
                mouse::Interaction::ResizingDiagonallyUp,
            ),
            edge_bar(
                window::Direction::South,
                Length::Fill,
                Length::Fixed(5.0),
                mouse::Interaction::ResizingVertically,
            ),
            edge_bar(
                window::Direction::SouthEast,
                Length::Fixed(8.0),
                Length::Fixed(5.0),
                mouse::Interaction::ResizingDiagonallyDown,
            ),
        ]
        .width(Length::Fill);

        let left_strip = edge_bar(
            window::Direction::West,
            Length::Fixed(4.0),
            Length::Fill,
            mouse::Interaction::ResizingHorizontally,
        );
        let right_strip = edge_bar(
            window::Direction::East,
            Length::Fixed(4.0),
            Length::Fill,
            mouse::Interaction::ResizingHorizontally,
        );

        stack![
            container(top_row)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_top(Length::Fill),
            container(bottom_row)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_bottom(Length::Fill),
            container(left_strip)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: 3.0,
                    right: 0.0,
                    bottom: 5.0,
                    left: 0.0,
                })
                .align_left(Length::Fill),
            container(right_strip)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: 3.0,
                    right: 0.0,
                    bottom: 5.0,
                    left: 0.0,
                })
                .align_right(Length::Fill),
        ]
        .into()
    }

    fn view_titlebar_drag_spacer(&self) -> Element<'_, Message> {
        mouse_area(space::horizontal().width(Length::Fill).height(Length::Fill))
            .on_press(Message::TitlebarDrag)
            .on_double_click(Message::WindowToggleMaximize)
            .on_right_press(Message::WindowSystemMenu)
            .into()
    }

    fn view_window_controls(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let max_icon = if self.window_maximized {
            icons::WIN_RESTORE_SVG
        } else {
            icons::WIN_MAXIMIZE_SVG
        };
        let min_btn = icon_chrome_btn(
            icons::WIN_MINIMIZE_SVG,
            14.0,
            false,
            Message::WindowMinimize,
            p,
        );
        let max_btn = icon_chrome_btn(max_icon, 13.5, false, Message::WindowToggleMaximize, p);
        let close_btn = button(icons::icon_svg(icons::CLOSE_SVG, 14.0, rgba(p.muted_ink)))
            .padding([6, 7])
            .style(move |_, status| {
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: if hovered {
                        Some(Background::Color(Color::from_rgba(
                            p.spell_error[0],
                            p.spell_error[1],
                            p.spell_error[2],
                            0.18,
                        )))
                    } else {
                        None
                    },
                    text_color: rgba(if hovered { p.spell_error } else { p.muted_ink }),
                    border: Border {
                        radius: 6.0.into(),
                        ..Border::default()
                    },
                    ..button::Style::default()
                }
            })
            .on_press(Message::WindowClose);

        row![min_btn, max_btn, close_btn]
            .spacing(2)
            .align_y(Alignment::Center)
            .into()
    }

    fn view_center_titlebar(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let is_dragging = self.dragging_tab.is_some();

        let mut bar = row![].spacing(6).align_y(Alignment::Center);

        if !self.outline_open {
            bar = bar.push(icon_chrome_btn(
                icons::PANEL_LEFT_SVG,
                16.0,
                false,
                Message::ToggleOutline,
                p,
            ));
        }

        // File menu trigger button
        let file_fg = rgba(if self.file_menu_open { p.accent } else { p.ink });
        let file_btn = button(
            row![
                text("File").size(12.5).color(file_fg),
                icons::icon_svg(icons::CHEVRON_DOWN_SVG, 12.0, file_fg),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([5, 9])
        .style(move |_, status| chrome_toggle_style(self.file_menu_open, status, p))
        .on_press(Message::ToggleFileMenu);
        bar = bar.push(file_btn);

        bar = bar.push(subtle_v_sep(p.border));

        if let Some((pane_id, tabs, active_tab)) = self.workspace.single_pane_leaf() {
            let is_focused = self.workspace.focused_pane == pane_id;
            bar = bar.push(self.view_tab_pills(pane_id, tabs, active_tab, is_focused));

            let tail_slot = DropZone::TabSlot(tabs.len());
            let tail_area: Element<'_, Message> = if is_dragging {
                mouse_area(space::horizontal().width(Length::Fill).height(Length::Fill))
                    .on_enter(Message::TabHoverDrop(Some((pane_id, tail_slot))))
                    .on_release(Message::TabDropOn(pane_id, tail_slot))
                    .into()
            } else {
                self.view_titlebar_drag_spacer()
            };
            bar = bar.push(tail_area);
        } else {
            let active_title = self
                .active_document()
                .map(|d| d.title.as_str())
                .unwrap_or("Folio");
            bar = bar
                .push(text(active_title).size(12.0).color(rgba(p.muted_ink)))
                .push(self.view_titlebar_drag_spacer());
        }

        bar = bar.push(icon_chrome_btn(
            icons::SETTINGS_SVG,
            16.0,
            self.settings_open,
            Message::ToggleSettings,
            p,
        ));

        if !self.right_panel_open {
            bar = bar
                .push(icon_chrome_btn(
                    icons::PANEL_RIGHT_SVG,
                    16.0,
                    false,
                    Message::ToggleRightPanel,
                    p,
                ))
                .push(subtle_v_sep(p.border))
                .push(self.view_window_controls());
        }

        container(bar)
            .height(Length::Fixed(40.0))
            .padding(Padding {
                top: 0.0,
                right: 10.0,
                bottom: 0.0,
                left: 10.0,
            })
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .style(move |_| flat_surface(p.chrome_bg))
            .into()
    }

    fn view_tab_pills<'a>(
        &'a self,
        pane_id: PaneId,
        tabs: &'a [crate::workspace::TabEntry],
        active_tab: usize,
        is_focused: bool,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let is_dragging = self.dragging_tab.is_some();
        let mut tab_row = row![].spacing(4).align_y(Alignment::Center);

        for (idx, entry) in tabs.iter().enumerate() {
            let is_active = idx == active_tab;
            let is_drop_hovered = self.hovered_drop == Some((pane_id, DropZone::TabSlot(idx)));
            let label = if entry.dirty {
                format!("{} ·", entry.title)
            } else {
                entry.title.clone()
            };

            let close_icon = icons::icon_svg(icons::CLOSE_SVG, 11.0, rgba(p.muted_ink));
            let pill_content = row![
                text(label)
                    .size(12.0)
                    .color(rgba(if is_active { p.ink } else { p.muted_ink })),
                button(close_icon)
                    .padding([2, 3])
                    .style(move |_, status| menu_row_style(status, p))
                    .on_press(Message::CloseTab(pane_id, idx)),
            ]
            .spacing(5)
            .align_y(Alignment::Center);

            let pill = container(pill_content).padding([4, 9]).style(move |_| {
                let bg = if is_drop_hovered {
                    rgba(p.selection)
                } else if is_active {
                    rgba(p.paper)
                } else {
                    Color::TRANSPARENT
                };
                let (border_col, border_w) = if is_drop_hovered {
                    (rgba(p.accent), 1.5)
                } else if is_active && is_focused {
                    (rgba(p.border), 1.0)
                } else {
                    (Color::TRANSPARENT, 0.0)
                };
                container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border {
                        color: border_col,
                        width: border_w,
                        radius: 6.0.into(),
                    },
                    text_color: Some(rgba(if is_active { p.ink } else { p.muted_ink })),
                    ..container::Style::default()
                }
            });

            let area = if is_dragging {
                mouse_area(pill)
                    .on_enter(Message::TabHoverDrop(Some((
                        pane_id,
                        DropZone::TabSlot(idx),
                    ))))
                    .on_exit(Message::TabHoverDrop(None))
                    .on_release(Message::TabDropOn(pane_id, DropZone::TabSlot(idx)))
            } else {
                mouse_area(pill).on_press(Message::TabDragStart(pane_id, idx, entry.title.clone()))
            };
            tab_row = tab_row.push(area);
        }

        tab_row = tab_row.push(icon_chrome_btn(
            icons::PLUS_SVG,
            14.0,
            false,
            Message::NewTabInPane(pane_id),
            p,
        ));
        tab_row.into()
    }

    fn view_outline_sidebar(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let heading_count = self.active_document().map_or(0, |doc| doc.headings.len());

        let mut header_row = row![
            icon_chrome_btn(icons::PANEL_LEFT_SVG, 16.0, true, Message::ToggleOutline, p,),
            text("Outline").size(12.5).color(rgba(p.ink)),
            self.view_titlebar_drag_spacer(),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if heading_count > 0 {
            header_row = header_row.push(
                container(
                    text(format!("{heading_count}"))
                        .size(10.5)
                        .color(rgba(p.muted_ink)),
                )
                .padding([1, 6])
                .style(move |_| container::Style {
                    background: Some(Background::Color(rgba(p.paper))),
                    border: Border {
                        color: rgba(p.border),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..container::Style::default()
                }),
            );
        }

        let header = container(header_row)
            .height(Length::Fixed(40.0))
            .padding(Padding {
                top: 0.0,
                right: 10.0,
                bottom: 0.0,
                left: 10.0,
            })
            .width(Length::Fill)
            .align_y(Alignment::Center);

        let body = container(self.view_outline_drawer())
            .padding([10, 10])
            .width(Length::Fill)
            .height(Length::Fill);

        container(column![header, hairline_h(p.border), body].height(Length::Fill))
            .width(Length::Fixed(244.0))
            .height(Length::Fill)
            .style(move |_| flat_surface(p.chrome_bg))
            .into()
    }

    fn view_file_menu(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let is_emacs = self.keymap_mode == KeymapMode::Emacs;
        let focused_pane = self.workspace.focused_pane;

        let menu_x = if self.outline_open { 255.0 } else { 44.0 };
        let menu_y = 44.0;
        let menu_w = 236.0;

        let file_row = |icon_bytes: &'static [u8],
                        label: &'static str,
                        shortcut: &'static str,
                        active: bool,
                        has_sub: bool,
                        msg: Message|
         -> Element<'_, Message> {
            let fg = rgba(if active { p.accent } else { p.ink });
            let ic_col = rgba(if active { p.accent } else { p.muted_ink });
            let mut inner = row![
                icons::icon_svg(icon_bytes, 14.0, ic_col),
                text(label).size(12.0).color(fg),
                space::horizontal(),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            if has_sub {
                inner = inner.push(icons::icon_svg(icons::CHEVRON_RIGHT_SVG, 13.0, ic_col));
            } else if !shortcut.is_empty() {
                inner = inner.push(text(shortcut).size(10.5).color(rgba(p.muted_ink)));
            }
            button(inner)
                .width(Length::Fill)
                .padding([6, 10])
                .style(move |_, status| {
                    if active {
                        pill_toggle_style(true, status, p)
                    } else {
                        menu_row_style(status, p)
                    }
                })
                .on_press(msg)
                .into()
        };

        let primary_col = column![
            file_row(
                icons::FILE_PLUS_SVG,
                "New Tab",
                if is_emacs { "" } else { "Ctrl+T" },
                false,
                false,
                Message::NewTabInPane(focused_pane),
            ),
            file_row(
                icons::FOLDER_OPEN_SVG,
                "Open…",
                if is_emacs { "C-x C-f" } else { "Ctrl+O" },
                false,
                false,
                Message::OpenFileDialog,
            ),
            file_row(
                icons::CLOCK_SVG,
                "Open Recent",
                "",
                self.file_menu_sub == FileMenuSubmenu::Recent,
                true,
                Message::SetFileMenuSubmenu(FileMenuSubmenu::Recent),
            ),
            hairline_h(p.border),
            file_row(
                icons::SAVE_SVG,
                "Save",
                if is_emacs { "C-x C-s" } else { "Ctrl+S" },
                false,
                false,
                Message::SaveActiveDocument,
            ),
            file_row(
                icons::SAVE_ALL_SVG,
                "Save As…",
                if is_emacs { "C-x C-w" } else { "Ctrl+Shift+S" },
                false,
                false,
                Message::SaveAsActiveDocument,
            ),
            hairline_h(p.border),
            file_row(
                icons::EXPORT_SVG,
                "Export As",
                "",
                self.file_menu_sub == FileMenuSubmenu::Export,
                true,
                Message::SetFileMenuSubmenu(FileMenuSubmenu::Export),
            ),
        ]
        .spacing(2);

        let primary_card = opaque(
            container(primary_col)
                .width(Length::Fixed(menu_w))
                .padding(6)
                .style(move |_| elevated_popover_style(p)),
        );

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CloseFileMenu);

        let menu_cluster: Element<'_, Message> = match self.file_menu_sub {
            FileMenuSubmenu::None => primary_card,
            FileMenuSubmenu::Recent => {
                let mut sub_col = column![].spacing(2);
                if self.recent_files.is_empty() {
                    sub_col = sub_col.push(
                        container(
                            text("No recent files yet")
                                .size(11.5)
                                .color(rgba(p.muted_ink)),
                        )
                        .padding([8, 10]),
                    );
                } else {
                    for path in &self.recent_files {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("Document")
                            .to_owned();
                        let parent = path
                            .parent()
                            .and_then(|dir| dir.to_str())
                            .map(|s| truncate(s, 36))
                            .unwrap_or_default();
                        let item = button(
                            column![
                                text(truncate(&name, 30)).size(12.0).color(rgba(p.ink)),
                                text(parent).size(10.0).color(rgba(p.muted_ink)),
                            ]
                            .spacing(1),
                        )
                        .width(Length::Fill)
                        .padding([5, 10])
                        .style(move |_, status| menu_row_style(status, p))
                        .on_press(Message::OpenRecentFile(path.clone()));
                        sub_col = sub_col.push(item);
                    }
                    sub_col = sub_col.push(hairline_h(p.border)).push(
                        button(
                            row![
                                icons::icon_svg(icons::TRASH_SVG, 13.0, rgba(p.muted_ink)),
                                text("Clear Recent").size(11.5).color(rgba(p.muted_ink)),
                            ]
                            .spacing(7)
                            .align_y(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding([6, 10])
                        .style(move |_, status| menu_row_style(status, p))
                        .on_press(Message::ClearRecentFiles),
                    );
                }
                let sub_card = opaque(
                    container(sub_col)
                        .width(Length::Fixed(256.0))
                        .padding(6)
                        .style(move |_| elevated_popover_style(p)),
                );
                row![
                    primary_card,
                    container(sub_card).padding(Padding {
                        top: 56.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 0.0,
                    }),
                ]
                .spacing(6)
                .align_y(Alignment::Start)
                .into()
            }
            FileMenuSubmenu::Export => {
                let export_row = |label: &'static str, ext: &'static str, msg: Message| {
                    button(
                        row![
                            icons::icon_svg(icons::FILE_TEXT_SVG, 13.5, rgba(p.muted_ink)),
                            text(label).size(12.0).color(rgba(p.ink)),
                            space::horizontal(),
                            text(ext).size(10.5).color(rgba(p.muted_ink)),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([6, 10])
                    .style(move |_, status| menu_row_style(status, p))
                    .on_press(msg)
                };
                let sub_col = column![
                    export_row("Markdown", ".md", Message::ExportMarkdown),
                    export_row("BibTeX", ".bib", Message::ExportBibtex),
                    export_row("CSL-JSON", ".json", Message::ExportCslJson),
                    export_row("Hayagriva YAML", ".yaml", Message::ExportHayagrivaYaml),
                    export_row("HTML Essay", ".html", Message::ExportHtml),
                ]
                .spacing(2);
                let sub_card = opaque(
                    container(sub_col)
                        .width(Length::Fixed(214.0))
                        .padding(6)
                        .style(move |_| elevated_popover_style(p)),
                );
                row![
                    primary_card,
                    container(sub_card).padding(Padding {
                        top: 158.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 0.0,
                    }),
                ]
                .spacing(6)
                .align_y(Alignment::Start)
                .into()
            }
        };

        stack![backdrop, pin(menu_cluster).x(menu_x).y(menu_y)].into()
    }

    fn view_settings_popover(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let snap = self.search_index.load();
        let bm_count = snap.bookmarks_count();
        let hist_count = snap.history_count();
        let styles = CitationStyle::all().map(StyleChoice);
        let fonts = ArticleFont::all().map(FontChoice);
        let raster_modes = [
            RasterChoice(RasterMode::Grayscale),
            RasterChoice(RasterMode::LcdSubpixel),
        ];
        let focus_modes = [
            FocusDimmingChoice(FocusDimmingMode::Off),
            FocusDimmingChoice(FocusDimmingMode::Paragraph),
            FocusDimmingChoice(FocusDimmingMode::Sentence),
        ];

        let nav_item = |tab: SettingsTab,
                        id_str: &'static str,
                        icon_bytes: &'static [u8],
                        label: &'static str| {
            let active = self.settings_tab == tab;
            let icon_col = rgba(if active { p.accent } else { p.muted_ink });
            let text_col = rgba(if active { p.accent } else { p.ink });
            container(
                button(
                    row![
                        icons::icon_svg(icon_bytes, 15.0, icon_col),
                        text(label).size(12.5).color(text_col),
                    ]
                    .spacing(9)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 10])
                .style(move |_, status| settings_nav_style(active, status, p))
                .on_press(Message::SelectSettingsTab(tab)),
            )
            .id(Id::new(id_str))
            .width(Length::Fill)
        };

        let sidebar_header = container(text("Settings").size(14.5).color(rgba(p.ink)))
            .height(Length::Fixed(48.0))
            .width(Length::Fill)
            .padding(Padding {
                top: 0.0,
                right: 16.0,
                bottom: 0.0,
                left: 16.0,
            })
            .align_y(Alignment::Center);

        let sidebar_nav = column![
            nav_item(
                SettingsTab::Typography,
                "settings-nav-typography",
                icons::TYPE_FACE_SVG,
                "Typography",
            ),
            nav_item(
                SettingsTab::Writing,
                "settings-nav-writing",
                icons::PEN_LINE_SVG,
                "Writing",
            ),
            nav_item(
                SettingsTab::Citations,
                "settings-nav-citations",
                icons::BOOK_OPEN_SVG,
                "Citations",
            ),
            nav_item(
                SettingsTab::FirefoxSync,
                "settings-nav-firefox-sync",
                icons::FIREFOX_SVG,
                "Firefox Sync",
            ),
        ]
        .spacing(4)
        .padding([10, 10]);

        let sidebar = container(column![sidebar_header, hairline_h(p.border), sidebar_nav])
            .width(Length::Fixed(190.0))
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(p.chrome_bg))),
                border: Border {
                    radius: iced::border::Radius {
                        top_left: 9.0,
                        top_right: 0.0,
                        bottom_right: 0.0,
                        bottom_left: 9.0,
                    },
                    ..Border::default()
                },
                ..container::Style::default()
            });

        let page_title = match self.settings_tab {
            SettingsTab::Typography => "Typography",
            SettingsTab::Writing => "Writing",
            SettingsTab::Citations => "Citations",
            SettingsTab::FirefoxSync => "Firefox Sync",
        };

        let content_header = container(
            row![
                text(page_title).size(14.5).color(rgba(p.ink)),
                space::horizontal(),
                icon_chrome_btn(icons::CLOSE_SVG, 15.0, false, Message::CloseSettings, p),
            ]
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(48.0))
        .width(Length::Fill)
        .padding(Padding {
            top: 0.0,
            right: 14.0,
            bottom: 0.0,
            left: 20.0,
        })
        .align_y(Alignment::Center);

        let page_body: Element<'_, Message> = match self.settings_tab {
            SettingsTab::Typography => {
                let font_picker = row![
                    text("Font family").size(12.0).color(rgba(p.ink)),
                    space::horizontal(),
                    pick_list(
                        fonts,
                        Some(FontChoice(self.typo.article_font)),
                        Message::SelectArticleFont,
                    )
                    .width(Length::Fixed(236.0))
                    .text_size(12.0)
                    .padding([6, 10])
                    .style(move |_, status| pick_list_style(status, p))
                    .menu_style(move |_| pick_list_menu_style(p)),
                ]
                .align_y(Alignment::Center);

                let preview_caption = format!(
                    "{} · {:.0} pt · {:.2}× leading · {:.0} px · {}",
                    self.typo.article_font.display_name(),
                    self.typo.font_size_px,
                    self.typo.line_height_mult,
                    self.typo.measure_px,
                    match self.typo.alignment {
                        AlignmentMode::Justified => "Justified",
                        AlignmentMode::RaggedRight => "Ragged right",
                    },
                );

                let preview_content: Element<'_, Message> =
                    if let Some((_, ref handle)) = self.font_preview_cache {
                        image(handle.clone())
                            .width(Length::Fill)
                            .height(Length::Fixed(142.0))
                            .content_fit(iced::ContentFit::Contain)
                            .into()
                    } else {
                        container(
                            text("Print Typography preview")
                                .size(13.0)
                                .color(rgba(p.muted_ink)),
                        )
                        .height(Length::Fixed(142.0))
                        .center_x(Length::Fill)
                        .center_y(Length::Fill)
                        .into()
                    };

                let preview_card = container(
                    column![
                        container(preview_content)
                            .width(Length::Fill)
                            .clip(true),
                        hairline_h(p.border),
                        container(
                            text(preview_caption)
                                .size(10.5)
                                .color(rgba(p.muted_ink)),
                        )
                        .padding([5, 12])
                        .width(Length::Fill)
                        .style(move |_| flat_surface(p.chrome_bg)),
                    ],
                )
                .width(Length::Fill)
                .padding(1)
                .clip(true)
                .style(move |_| container::Style {
                    background: Some(Background::Color(rgba(p.paper))),
                    border: Border {
                        color: rgba(p.border),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..container::Style::default()
                });

                let theme_radios = column![
                    text("Theme").size(11.0).color(rgba(p.muted_ink)),
                    row![
                        container(
                            radio(
                                "Paper Light",
                                PaperTheme::PaperLight,
                                Some(self.theme),
                                |t| Message::SelectTheme(ThemeChoice(t)),
                            )
                            .size(15.0)
                            .spacing(7)
                            .text_size(12.0)
                            .style(move |_, status| radio_style(status, p)),
                        )
                        .id(Id::new("settings-theme-paper")),
                        container(
                            radio(
                                "Warm Sepia",
                                PaperTheme::WarmSepia,
                                Some(self.theme),
                                |t| Message::SelectTheme(ThemeChoice(t)),
                            )
                            .size(15.0)
                            .spacing(7)
                            .text_size(12.0)
                            .style(move |_, status| radio_style(status, p)),
                        )
                        .id(Id::new("settings-theme-sepia")),
                        container(
                            radio(
                                "Dark Ink",
                                PaperTheme::DarkInk,
                                Some(self.theme),
                                |t| Message::SelectTheme(ThemeChoice(t)),
                            )
                            .size(15.0)
                            .spacing(7)
                            .text_size(12.0)
                            .style(move |_, status| radio_style(status, p)),
                        )
                        .id(Id::new("settings-theme-dark")),
                    ]
                    .spacing(22)
                    .align_y(Alignment::Center),
                ]
                .spacing(6);

                let stepper = |label: &'static str,
                               value: String,
                               dec: Message,
                               inc: Message|
                 -> Element<'_, Message> {
                    column![
                        text(label).size(11.0).color(rgba(p.muted_ink)),
                        row![
                            icon_chrome_btn(icons::MINUS_SVG, 13.0, false, dec, p),
                            text(value)
                                .size(12.0)
                                .color(rgba(p.ink))
                                .width(Length::Fill)
                                .align_x(Alignment::Center),
                            icon_chrome_btn(icons::PLUS_SVG, 13.0, false, inc, p),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(4)
                    .width(Length::Fill)
                    .into()
                };

                let alignment_and_raster = row![
                    column![
                        text("Alignment").size(11.0).color(rgba(p.muted_ink)),
                        row![
                            container(
                                radio(
                                    "Justified",
                                    AlignmentMode::Justified,
                                    Some(self.typo.alignment),
                                    Message::SetAlignment,
                                )
                                .size(15.0)
                                .spacing(7)
                                .text_size(12.0)
                                .style(move |_, status| radio_style(status, p)),
                            )
                            .id(Id::new("settings-align-justified")),
                            container(
                                radio(
                                    "Ragged right",
                                    AlignmentMode::RaggedRight,
                                    Some(self.typo.alignment),
                                    Message::SetAlignment,
                                )
                                .size(15.0)
                                .spacing(7)
                                .text_size(12.0)
                                .style(move |_, status| radio_style(status, p)),
                            )
                            .id(Id::new("settings-align-ragged")),
                        ]
                        .spacing(16)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(8)
                    .width(Length::Fill),
                    column![
                        text("Rasterization").size(11.0).color(rgba(p.muted_ink)),
                        pick_list(
                            raster_modes,
                            Some(RasterChoice(self.raster_mode)),
                            Message::SetRasterMode,
                        )
                        .width(Length::Fixed(180.0))
                        .text_size(12.0)
                        .padding([5, 9])
                        .style(move |_, status| pick_list_style(status, p))
                        .menu_style(move |_| pick_list_menu_style(p)),
                    ]
                    .spacing(5),
                ]
                .spacing(16)
                .align_y(Alignment::Start);

                let opentype_checks = column![
                    text("OpenType features").size(11.0).color(rgba(p.muted_ink)),
                    row![
                        checkbox(self.typo.enable_ligatures)
                            .label("Ligatures")
                            .on_toggle(Message::SetLigatures)
                            .size(15.0)
                            .spacing(7)
                            .text_size(12.0)
                            .style(move |_, status| checkbox_style(status, p)),
                        checkbox(self.typo.enable_hyphenation)
                            .label("Hyphenation")
                            .on_toggle(Message::SetHyphenation)
                            .size(15.0)
                            .spacing(7)
                            .text_size(12.0)
                            .style(move |_, status| checkbox_style(status, p)),
                        checkbox(self.typo.enable_hanging_punctuation)
                            .label("Hanging punctuation")
                            .on_toggle(Message::SetHangingPunctuation)
                            .size(15.0)
                            .spacing(7)
                            .text_size(12.0)
                            .style(move |_, status| checkbox_style(status, p)),
                    ]
                    .spacing(18)
                    .align_y(Alignment::Center),
                ]
                .spacing(7);

                column![
                    font_picker,
                    preview_card,
                    theme_radios,
                    row![
                        stepper(
                            "Font size",
                            format!("{:.0} pt", self.typo.font_size_px),
                            Message::StepFontSize(-1.0),
                            Message::StepFontSize(1.0),
                        ),
                        stepper(
                            "Line height",
                            format!("{:.2}×", self.typo.line_height_mult),
                            Message::StepLineHeight(-0.05),
                            Message::StepLineHeight(0.05),
                        ),
                        stepper(
                            "Column width",
                            format!("{:.0} px", self.typo.measure_px),
                            Message::StepMeasure(-40.0),
                            Message::StepMeasure(40.0),
                        ),
                    ]
                    .spacing(12),
                    alignment_and_raster,
                    opentype_checks,
                ]
                .spacing(13)
                .into()
            }

            SettingsTab::Writing => {
                let custom_words = self.personal_dict.words().len();
                let dict_note = if custom_words == 1 {
                    "1 custom word saved in dictionary.txt · F7 / Shift+F7 steps issues · Tab accepts inline suggestions".to_owned()
                } else {
                    format!(
                        "{custom_words} custom words saved in dictionary.txt · F7 / Shift+F7 steps issues · Tab accepts inline suggestions"
                    )
                };

                column![
                    column![
                        text("Focus").size(11.0).color(rgba(p.muted_ink)),
                        row![
                            text("Focus dimming").size(12.0).color(rgba(p.ink)),
                            space::horizontal(),
                            pick_list(
                                focus_modes,
                                Some(FocusDimmingChoice(self.focus_dimming)),
                                Message::SetFocusDimming,
                            )
                            .width(Length::Fixed(180.0))
                            .text_size(12.0)
                            .padding([6, 10])
                            .style(move |_, status| pick_list_style(status, p))
                            .menu_style(move |_| pick_list_menu_style(p)),
                        ]
                        .align_y(Alignment::Center),
                        checkbox(self.typewriter_scroll)
                            .label("Typewriter scroll (keep active line centered)")
                            .on_toggle(Message::SetTypewriter)
                            .size(15.0)
                            .spacing(8)
                            .text_size(12.0)
                            .style(move |_, status| checkbox_style(status, p)),
                    ]
                    .spacing(10),
                    hairline_h(p.border),
                    column![
                        text("Keybindings").size(11.0).color(rgba(p.muted_ink)),
                        column![
                            container(
                                radio(
                                    "Hybrid CUA",
                                    KeymapMode::Cua,
                                    Some(self.keymap_mode),
                                    Message::SetKeymap,
                                )
                                .size(15.0)
                                .spacing(8)
                                .text_size(12.5)
                                .style(move |_, status| radio_style(status, p)),
                            )
                            .id(Id::new("settings-keymap-cua")),
                            container(
                                text("Ctrl+C/X/V/Z/Y clipboard and undo, Ctrl+Shift+A select all, Ctrl+Shift+F find, plus Emacs Ctrl+A/E/F/B/P/N/K/D.")
                                    .size(11.0)
                                    .color(rgba(p.muted_ink)),
                            )
                            .padding(Padding {
                                top: 0.0,
                                right: 0.0,
                                bottom: 0.0,
                                left: 23.0,
                            }),
                        ]
                        .spacing(3),
                        column![
                            container(
                                radio(
                                    "Emacs",
                                    KeymapMode::Emacs,
                                    Some(self.keymap_mode),
                                    Message::SetKeymap,
                                )
                                .size(15.0)
                                .spacing(8)
                                .text_size(12.5)
                                .style(move |_, status| radio_style(status, p)),
                            )
                            .id(Id::new("settings-keymap-emacs")),
                            container(
                                text("Full Emacs bindings: C-x/C-c chords, kill ring C-k/C-w/M-w/C-y/M-y, and lossless C-/ undo.")
                                    .size(11.0)
                                    .color(rgba(p.muted_ink)),
                            )
                            .padding(Padding {
                                top: 0.0,
                                right: 0.0,
                                bottom: 0.0,
                                left: 23.0,
                            }),
                        ]
                        .spacing(3),
                    ]
                    .spacing(10),
                    hairline_h(p.border),
                    column![
                        text("Spellcheck").size(11.0).color(rgba(p.muted_ink)),
                        checkbox(self.spellcheck_enabled)
                            .label("Enable live spellcheck and inline suggestions")
                            .on_toggle(Message::SetSpellcheck)
                            .size(15.0)
                            .spacing(8)
                            .text_size(12.0)
                            .style(move |_, status| checkbox_style(status, p)),
                        container(text(dict_note).size(11.0).color(rgba(p.muted_ink))).padding(
                            Padding {
                                top: 0.0,
                                right: 0.0,
                                bottom: 0.0,
                                left: 23.0,
                            },
                        ),
                    ]
                    .spacing(7),
                ]
                .spacing(16)
                .into()
            }

            SettingsTab::Citations => column![
                column![
                    text("Defaults for new documents")
                        .size(12.5)
                        .color(rgba(p.ink)),
                    text("New documents and files without their own override inherit these settings. Change the current document in the right Citations panel.")
                        .size(11.5)
                        .color(rgba(p.muted_ink)),
                ]
                .spacing(4),
                hairline_h(p.border),
                row![
                    text("Default style").size(12.0).color(rgba(p.ink)),
                    space::horizontal(),
                    pick_list(
                        styles,
                        Some(StyleChoice(self.citation_style)),
                        Message::SelectDefaultCitationStyle,
                    )
                    .width(Length::Fixed(300.0))
                    .text_size(12.0)
                    .padding([6, 10])
                    .style(move |_, status| pick_list_style(status, p))
                    .menu_style(move |_| pick_list_menu_style(p)),
                ]
                .align_y(Alignment::Center),
                column![
                    text("Default placement")
                        .size(11.0)
                        .color(rgba(p.muted_ink)),
                    container(
                        radio(
                            BibliographyPlacement::Bibliography.display_name(),
                            BibliographyPlacement::Bibliography,
                            Some(self.placement),
                            Message::SelectDefaultPlacement,
                        )
                        .size(15.0)
                        .spacing(8)
                        .text_size(12.0)
                        .style(move |_, status| radio_style(status, p)),
                    )
                    .id(Id::new("settings-default-placement-bib")),
                    container(
                        radio(
                            BibliographyPlacement::Footnote.display_name(),
                            BibliographyPlacement::Footnote,
                            Some(self.placement),
                            Message::SelectDefaultPlacement,
                        )
                        .size(15.0)
                        .spacing(8)
                        .text_size(12.0)
                        .style(move |_, status| radio_style(status, p)),
                    )
                    .id(Id::new("settings-default-placement-footnote")),
                ]
                .spacing(9),
            ]
            .spacing(16)
            .into(),

            SettingsTab::FirefoxSync => {
                let sync_section: Element<'_, Message> = if let Some(ref creds) = self.sync_creds {
                    let acct = creds
                        .email
                        .as_deref()
                        .unwrap_or("Mozilla Account connected");
                    let sync_btn_label = if self.cloud_sync_in_flight {
                        "Syncing…"
                    } else {
                        "Sync Now"
                    };
                    column![
                        text(acct).size(12.5).color(rgba(p.ink)),
                        text(format!("{bm_count} bookmarks · {hist_count} history entries"))
                            .size(11.5)
                            .color(rgba(p.muted_ink)),
                        row![
                            action_btn(sync_btn_label, Message::TriggerCloudSync, p),
                            quiet_btn("Disconnect", false, Message::DisconnectFirefoxSync, p),
                        ]
                        .spacing(6),
                    ]
                    .spacing(8)
                    .into()
                } else if self.pending_fxa.is_some() {
                    column![
                        text("Sign in via your browser, then paste the redirect URL or code:")
                            .size(11.5)
                            .color(rgba(p.muted_ink)),
                        row![
                            text_input(
                                "https://accounts.firefox.com/oauth/success/...?code=...",
                                &self.fxa_redirect_input,
                            )
                            .id(Id::new("fxa-redirect-input"))
                            .on_input(Message::FxaRedirectInputChanged)
                            .on_submit(Message::CompleteFirefoxSyncSignIn)
                            .size(11.5)
                            .padding([6, 8])
                            .style(move |_, status| text_input_style(status, p)),
                            action_btn("Connect", Message::CompleteFirefoxSyncSignIn, p),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        row![
                            quiet_btn("Copy Sign-In URL", false, Message::CopyFirefoxAuthUrl, p),
                            quiet_btn("Cancel", false, Message::CancelFirefoxSyncSignIn, p),
                        ]
                        .spacing(6),
                    ]
                    .spacing(8)
                    .into()
                } else {
                    let sign_in_btn = button(
                        row![
                            icons::icon_svg(icons::FIREFOX_SVG, 14.0, rgba(p.accent)),
                            text("Sign in with Firefox Sync")
                                .size(11.5)
                                .color(rgba(p.ink)),
                        ]
                        .spacing(7)
                        .align_y(Alignment::Center),
                    )
                    .padding([6, 12])
                    .style(move |_, status| pill_toggle_style(false, status, p))
                    .on_press(Message::StartFirefoxSyncSignIn);

                    row![
                        column![
                            text("Local browser archive").size(12.5).color(rgba(p.ink)),
                            text(format!("{bm_count} bookmarks · {hist_count} history entries"))
                                .size(11.0)
                                .color(rgba(p.muted_ink)),
                        ]
                        .spacing(3),
                        space::horizontal(),
                        sign_in_btn,
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .into()
                };

                column![
                    row![
                        icons::icon_svg(icons::FIREFOX_SVG, 26.0, rgba(p.accent)),
                        column![
                            text("Firefox Sync").size(13.0).color(rgba(p.ink)),
                            text("Sync Firefox bookmarks and browsing history into Folio's citation Library.")
                                .size(11.5)
                                .color(rgba(p.muted_ink)),
                        ]
                        .spacing(2),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                    container(sync_section)
                        .width(Length::Fill)
                        .padding(14)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(rgba(p.chrome_bg))),
                            border: Border {
                                color: rgba(p.border),
                                width: 1.0,
                                radius: 8.0.into(),
                            },
                            ..container::Style::default()
                        }),
                ]
                .spacing(14)
                .into()
            }
        };

        let right_pane = column![
            content_header,
            hairline_h(p.border),
            container(page_body)
                .padding([16, 20])
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        let card = container(
            row![sidebar, hairline_v(p.border), right_pane]
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fixed(740.0))
        .height(Length::Fixed(560.0))
        .padding(1)
        .style(move |_| elevated_popover_style(p));

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.22))),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::CloseSettings);

        let centered = container(opaque(card))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        stack![backdrop, centered].into()
    }

    fn view_citation_editor_modal<'a>(
        &'a self,
        ed: &'a CitationEditorState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let kinds = CitationKind::all();

        let field_label =
            move |label: &'static str| text(label).size(11.0).color(rgba(p.muted_ink));

        let enrich_label = if ed.enriching {
            "Fetching DOI / URL…"
        } else {
            "Enrich from DOI / URL"
        };

        let body = column![
            row![
                column![
                    text(format!("Edit citation @{}", ed.cite_key))
                        .size(15.0)
                        .color(rgba(p.ink)),
                    text(truncate(&ed.url, 68))
                        .size(11.0)
                        .color(rgba(p.muted_ink)),
                ]
                .spacing(2),
                space::horizontal(),
                quiet_btn("Close", false, Message::CloseCitationEditor, p),
            ]
            .align_y(Alignment::Center),
            hairline_h(p.border),
            column![
                field_label("Title"),
                text_input("Article, paper, book, or page title", &ed.title)
                    .id(Id::new("citation-editor-title"))
                    .on_input(Message::EditorTitleChanged)
                    .on_submit(Message::SaveCitationEditor)
                    .size(12.5)
                    .padding([7, 9])
                    .style(move |_, status| text_input_style(status, p)),
            ]
            .spacing(4),
            column![
                field_label("Authors (separate multiple with ;)"),
                text_input("Knuth, Donald E.; Plass, Michael F.", &ed.authors)
                    .on_input(Message::EditorAuthorsChanged)
                    .on_submit(Message::SaveCitationEditor)
                    .size(12.5)
                    .padding([7, 9])
                    .style(move |_, status| text_input_style(status, p)),
            ]
            .spacing(4),
            row![
                column![
                    field_label("Source type"),
                    pick_list(kinds, Some(ed.entry_type), Message::EditorEntryTypeSelected,)
                        .width(Length::Fill)
                        .text_size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| pick_list_style(status, p))
                        .menu_style(move |_| pick_list_menu_style(p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(5)),
                column![
                    field_label("Published date"),
                    text_input("YYYY-MM-DD", &ed.date)
                        .on_input(Message::EditorDateChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(4)),
                column![
                    field_label("Accessed date"),
                    text_input("YYYY-MM-DD", &ed.accessed_at)
                        .on_input(Message::EditorAccessedChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(4)),
            ]
            .spacing(8),
            row![
                column![
                    field_label("Journal / Proceedings / Book"),
                    text_input("Container title (optional)", &ed.container_title)
                        .on_input(Message::EditorContainerChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(6)),
                column![
                    field_label("Publisher / Site"),
                    text_input("Publisher or site name", &ed.publisher)
                        .on_input(Message::EditorPublisherChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(5)),
            ]
            .spacing(8),
            row![
                column![
                    field_label("Volume"),
                    text_input("42", &ed.volume)
                        .on_input(Message::EditorVolumeChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(2)),
                column![
                    field_label("Issue"),
                    text_input("3", &ed.issue)
                        .on_input(Message::EditorIssueChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(2)),
                column![
                    field_label("Pages"),
                    text_input("112-128", &ed.pages)
                        .on_input(Message::EditorPagesChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(3)),
                column![
                    field_label("DOI"),
                    text_input("10.1145/...", &ed.doi)
                        .on_input(Message::EditorDoiChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(5)),
            ]
            .spacing(8),
            hairline_h(p.border),
            row![
                quiet_btn(enrich_label, ed.enriching, Message::EnrichFromEditor, p),
                space::horizontal(),
                quiet_btn("Cancel", false, Message::CloseCitationEditor, p),
                action_btn("Save changes", Message::SaveCitationEditor, p),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(10);

        let card = container(body)
            .width(Length::Fixed(580.0))
            .padding(20)
            .style(move |_| elevated_popover_style(p));

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.24))),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::CloseCitationEditor);

        let centered = container(opaque(card))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        stack![backdrop, centered].into()
    }

    fn view_citation_hover_card<'a>(
        &'a self,
        doc_id: DocId,
        cit: &'a VisibleCitationRect,
        card_w: f32,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let snap = self.search_index.load();
        let open_doc = self.documents.get(&doc_id);

        let mut card_col = column![].spacing(8);
        for (i, key) in cit.keys.iter().enumerate() {
            if i > 0 {
                card_col = card_col.push(hairline_h(p.border));
            }
            let record = snap.get_by_key(key);
            let bib_text = open_doc
                .and_then(|d| d.formatted.entries.iter().find(|e| e.cite_key == *key))
                .map(|e| e.formatted_text.clone())
                .or_else(|| {
                    record.map(|r| {
                        let mut parts = Vec::new();
                        if !r.authors.is_empty() {
                            parts.push(r.authors.join("; "));
                        }
                        parts.push(r.title.clone());
                        if let Some(ref ct) = r.container_title {
                            parts.push(ct.clone());
                        }
                        if let Some(ref d) = r.date {
                            parts.push(d.clone());
                        }
                        parts.push(r.url.clone());
                        parts.join(". ")
                    })
                })
                .unwrap_or_else(|| format!("Citation @{key} (not yet in library)"));

            let domain = record.map(BookmarkCitation::domain).unwrap_or_default();
            let kind_label = record
                .map(|r| r.entry_type.display_name())
                .unwrap_or("Citation");
            let eyebrow_right = record
                .and_then(|r| r.doi.as_deref())
                .map(|d| format!("DOI {d}"))
                .unwrap_or_else(|| truncate(&domain, 34));

            let mut eyebrow = row![].spacing(6).align_y(Alignment::Center);
            if !domain.is_empty() {
                eyebrow = eyebrow.push(self.view_domain_icon(&domain));
            }
            let kind_pill = container(text(kind_label).size(10.0).color(rgba(p.accent)))
                .padding([2, 6])
                .style(move |_| container::Style {
                    background: Some(Background::Color(rgba(p.selection))),
                    border: Border {
                        radius: 8.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                });
            eyebrow = eyebrow
                .push(kind_pill)
                .push(text(eyebrow_right).size(10.5).color(rgba(p.muted_ink)));

            let mut footer = row![text(format!("@{key}")).size(10.5).color(rgba(p.accent)),]
                .spacing(6)
                .align_y(Alignment::Center);

            if let Some(r) = record
                && !r.accessed_at.is_empty()
            {
                footer = footer.push(
                    text(format!("· Accessed {}", r.accessed_at))
                        .size(10.5)
                        .color(rgba(p.muted_ink)),
                );
            }
            footer = footer.push(space::horizontal());
            if record.is_some() {
                footer = footer
                    .push(quiet_btn(
                        "Enrich",
                        false,
                        Message::TriggerEnrich(key.clone()),
                        p,
                    ))
                    .push(quiet_btn(
                        "Edit",
                        false,
                        Message::OpenCitationEditor(key.clone()),
                        p,
                    ));
            }

            card_col = card_col.push(
                column![
                    eyebrow,
                    text(bib_text).size(12.5).color(rgba(p.ink)),
                    footer,
                ]
                .spacing(6),
            );
        }

        container(opaque(card_col))
            .width(Length::Fixed(card_w))
            .padding(12)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    fn view_pane_node<'a>(&'a self, node: &'a PaneNode) -> Element<'a, Message> {
        match node {
            PaneNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_portion = ((*ratio * 100.0).round() as u16).clamp(10, 90);
                let second_portion = 100 - first_portion;
                let a = self.view_pane_node(first);
                let b = self.view_pane_node(second);
                match axis {
                    SplitAxis::Vertical => row![
                        container(a)
                            .width(Length::FillPortion(first_portion))
                            .height(Length::Fill),
                        rule::vertical(1),
                        container(b)
                            .width(Length::FillPortion(second_portion))
                            .height(Length::Fill),
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                    SplitAxis::Horizontal => column![
                        container(a)
                            .width(Length::Fill)
                            .height(Length::FillPortion(first_portion)),
                        rule::horizontal(1),
                        container(b)
                            .width(Length::Fill)
                            .height(Length::FillPortion(second_portion)),
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                }
            }
            PaneNode::Leaf {
                pane_id,
                tabs,
                active_tab,
            } => self.view_leaf_pane(*pane_id, tabs, *active_tab),
        }
    }

    fn view_leaf_pane<'a>(
        &'a self,
        pane_id: PaneId,
        tabs: &'a [crate::workspace::TabEntry],
        active_tab: usize,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let is_focused = self.workspace.focused_pane == pane_id;
        let is_dragging = self.dragging_tab.is_some();

        let is_single_pane = self.workspace.is_single_pane();
        let tab_bar = (!is_single_pane).then(|| {
            let tail_slot = DropZone::TabSlot(tabs.len());
            let tail_area: Element<'_, Message> = if is_dragging {
                mouse_area(space::horizontal())
                    .on_enter(Message::TabHoverDrop(Some((pane_id, tail_slot))))
                    .on_release(Message::TabDropOn(pane_id, tail_slot))
                    .into()
            } else {
                space::horizontal().into()
            };
            let focus_bar_color = if is_focused {
                rgba(p.accent)
            } else {
                Color::TRANSPARENT
            };
            let focus_strip = container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fixed(2.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(focus_bar_color)),
                    ..container::Style::default()
                });
            let tab_row = row![
                self.view_tab_pills(pane_id, tabs, active_tab, is_focused),
                tail_area,
            ]
            .spacing(4)
            .align_y(Alignment::Center);
            container(column![
                focus_strip,
                container(tab_row).padding([4, 10]).width(Length::Fill),
            ])
            .width(Length::Fill)
            .style(move |_| flat_surface(p.chrome_bg))
        });

        // Document canvas rendered via direct wgpu Primitive.
        let active_entry = tabs.get(active_tab);
        let active_tab_arc = active_entry.and_then(|e| self.tab_models.get(&e.tab_id));
        let drag_for_pane = self.block_drag.as_ref().filter(|d| d.pane_id == pane_id);
        let modal_open = self.settings_open
            || self.file_menu_open
            || self.kill_ring_picker.is_some()
            || self.insert_picker.is_some()
            || self.block_menu.is_some()
            || self.context_menu.is_some();

        let canvas: Element<'_, Message> = if let Some(tab_arc) = active_tab_arc {
            let ac_open = self
                .autocomplete
                .as_ref()
                .is_some_and(|a| a.pane_id == pane_id);
            DocumentWidget {
                pane_id: pane_id.0,
                is_focused,
                accepts_keyboard: is_focused && self.editor_has_focus && !modal_open,
                autocomplete_open: ac_open,
                block_menu_open: self.block_menu.is_some(),
                block_drag_pending: drag_for_pane.is_some(),
                block_drag_active: drag_for_pane.filter(|d| d.moved).map(|d| d.from_block),
                drop_indicator_y: drag_for_pane.and_then(|d| d.drop_indicator_y),
                spellcheck_enabled: self.spellcheck_enabled,
                focused_spell_issue: is_focused
                    .then(|| self.focused_spell_issue.clone())
                    .flatten(),
                tab: Arc::clone(tab_arc),
                services: Arc::clone(&self.services),
                theme: self.theme,
                typo: self.typo.clone(),
                raster_mode: self.raster_mode,
                focus_dimming: self.focus_dimming,
                typewriter_scroll: self.typewriter_scroll,
                on_signal: Box::new(Message::Document),
            }
            .into()
        } else {
            container(text("No open document"))
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

        let mut layers = stack![canvas];

        // Native crisp image overlays pinned strictly inside the document pane (clipped below).
        let visible_images = active_tab_arc
            .map(|arc| self.visible_images_for_tab(arc))
            .unwrap_or_default();
        for img_rect in &visible_images {
            if let Some(cached) = self.image_cache.get(&img_rect.path) {
                let img_widget = image(cached.handle.clone())
                    .width(Length::Fixed(img_rect.width))
                    .height(Length::Fixed(img_rect.height))
                    .content_fit(iced::ContentFit::Fill);
                layers = layers.push(UnclampedPin::new(
                    img_widget,
                    img_rect.x,
                    img_rect.y,
                    img_rect.width,
                    img_rect.height,
                ));
            }
        }

        // Notion-style hover chrome (bottom `+` inserter and top-right `Replace image…` button).
        // These stay hidden while the Block Action Menu is open; the left-margin drag gripper is
        // rendered separately above the menu so dragging and type changes are never mutually exclusive.
        if !is_dragging
            && self.block_drag.is_none()
            && !self.settings_open
            && !self.file_menu_open
            && self.kill_ring_picker.is_none()
            && self.context_menu.is_none()
            && self.block_menu.is_none()
            && !self.shift_held
            && let Some((hp, cached_br)) = self.hovered_block
            && hp == pane_id
        {
            let (br, vp_h) = active_tab_arc
                .and_then(|arc| arc.lock().ok())
                .map(|t| {
                    let found = t
                        .visible_blocks
                        .iter()
                        .copied()
                        .find(|r| r.block_idx == cached_br.block_idx)
                        .unwrap_or(cached_br);
                    (found, t.last_viewport_height)
                })
                .unwrap_or((cached_br, 800.0));

            if br.block_type != BlockType::BibliographyEntry
                && br.y + br.height > 12.0
                && br.height > 4.0
            {
                // 1. Top-right `Replace image…` hover button for Image blocks.
                if br.block_type == BlockType::Image {
                    let (btn_x, btn_y) = if let Some(img) = visible_images
                        .iter()
                        .find(|im| im.block_idx == br.block_idx)
                    {
                        (
                            (img.x + img.width - 118.0).max(img.x + 6.0),
                            (img.y + 8.0).clamp(8.0, (vp_h - 36.0).max(8.0)),
                        )
                    } else {
                        (
                            (br.x + br.width - 118.0).max(br.x + 6.0),
                            (br.y + 8.0).clamp(8.0, (vp_h - 36.0).max(8.0)),
                        )
                    };
                    let replace_btn = button(text("Replace image…").size(11.5).color(rgba(p.ink)))
                        .padding([4, 9])
                        .style(move |_, status| {
                            let hovered =
                                matches!(status, button::Status::Hovered | button::Status::Pressed);
                            button::Style {
                                background: Some(Background::Color(rgba(if hovered {
                                    p.selection
                                } else {
                                    p.paper
                                }))),
                                text_color: rgba(if hovered { p.accent } else { p.ink }),
                                border: Border {
                                    color: rgba(if hovered { p.accent } else { p.border }),
                                    width: 1.0,
                                    radius: 6.0.into(),
                                },
                                shadow: Shadow {
                                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
                                    offset: Vector::new(0.0, 2.0),
                                    blur_radius: 6.0,
                                },
                                ..button::Style::default()
                            }
                        })
                        .on_press(Message::ReplaceImageBlock(pane_id, br.block_idx));
                    layers = layers.push(pin(replace_btn).x(btn_x).y(btn_y));
                }

                // 2. Subtle bottom `+` inserter bar sitting cleanly in the gap below the hovered block.
                if br.y + br.height >= 24.0 {
                    let bar_y = (br.y + br.height - 11.0).max(8.0);
                    let picker_x = (br.x + (br.width * 0.5 - 155.0).max(0.0)).max(16.0);
                    let picker_y = bar_y + 20.0;
                    let plus_pill = button(text("+").size(12.0).color(rgba(p.muted_ink)))
                        .padding([0, 7])
                        .style(move |_, status| {
                            let hovered =
                                matches!(status, button::Status::Hovered | button::Status::Pressed);
                            button::Style {
                                background: Some(Background::Color(if hovered {
                                    rgba(p.selection)
                                } else {
                                    rgba(p.paper)
                                })),
                                text_color: rgba(if hovered { p.accent } else { p.muted_ink }),
                                border: Border {
                                    color: rgba(if hovered { p.accent } else { p.border }),
                                    width: 1.0,
                                    radius: 9.0.into(),
                                },
                                ..button::Style::default()
                            }
                        })
                        .on_press(Message::OpenInsertPicker(
                            pane_id,
                            br.block_idx,
                            picker_x,
                            picker_y,
                        ));

                    let mut subtle_line = rgba(p.border);
                    subtle_line.a = 0.65;
                    let line_seg = move || {
                        container(space::horizontal())
                            .width(Length::Fill)
                            .height(Length::Fixed(1.0))
                            .style(move |_| container::Style {
                                background: Some(Background::Color(subtle_line)),
                                ..container::Style::default()
                            })
                    };
                    let insert_bar = row![line_seg(), plus_pill, line_seg()]
                        .spacing(6)
                        .width(Length::Fixed(br.width))
                        .align_y(Alignment::Center);
                    layers = layers.push(pin(insert_bar).x(br.x).y(bar_y));
                }
            }
        }

        // Wikipedia-style floating hover preview card when hovering over an inline citation.
        if !is_dragging
            && !self.settings_open
            && self.editing_citation.is_none()
            && self.kill_ring_picker.is_none()
            && self.autocomplete.is_none()
            && self.insert_picker.is_none()
            && self.block_menu.is_none()
            && self.context_menu.is_none()
            && let Some((cp, ref cit)) = self.hovered_citation
            && cp == pane_id
            && let Some(active_entry) = active_entry
        {
            let (vp_w, vp_h) = active_tab_arc
                .and_then(|arc| arc.lock().ok())
                .map_or((1200.0, 800.0), |t| {
                    (t.last_viewport_width, t.last_viewport_height)
                });
            let (cx, cy, card_w, _card_h) = citation_popup_rect(cit, vp_w, vp_h);
            let card = self.view_citation_hover_card(active_entry.doc_id, cit, card_w);
            layers = layers.push(pin(card).x(cx).y(cy));
        }

        // Anchor the floating `[@` citation autocomplete popup beside the caret in this pane,
        // clamping against live pane dimensions so long pasted URLs never clip off-screen.
        if let Some(ref ac) = self.autocomplete
            && ac.pane_id == pane_id
        {
            let (vp_w, vp_h) = active_tab_arc
                .and_then(|arc| arc.lock().ok())
                .map_or((1200.0, 800.0), |t| {
                    (t.last_viewport_width, t.last_viewport_height)
                });
            let popup = self.view_citation_autocomplete(ac);
            let px = ac.caret_rect.x.clamp(16.0, (vp_w - 476.0).max(16.0));
            let py = (ac.caret_rect.y + ac.caret_rect.height + 6.0)
                .clamp(16.0, (vp_h - 340.0).max(16.0));
            layers = layers.push(pin(opaque(popup)).x(px).y(py));
        }

        // Floating Insert Block Picker popover (opened from the hover `+` bar).
        if let Some(ref picker) = self.insert_picker
            && picker.pane_id == pane_id
        {
            let dismiss_bg = mouse_area(
                container(space::horizontal())
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::DismissOverlay);
            let (vp_w, vp_h) = active_tab_arc
                .and_then(|arc| arc.lock().ok())
                .map_or((1200.0, 800.0), |t| {
                    (t.last_viewport_width, t.last_viewport_height)
                });
            let px = picker.x.clamp(16.0, (vp_w - 332.0).max(16.0));
            let py = picker.y.clamp(16.0, (vp_h - 260.0).max(16.0));
            layers = layers.push(dismiss_bg);
            layers = layers.push(pin(opaque(self.view_insert_picker(picker))).x(px).y(py));
        }

        // Floating Block Action Menu (opened by clicking a left gripper or selecting blocks).
        // Intentionally uses no full-pane backdrop so hover tracking and the left-margin drag
        // grippers stay interactive alongside the menu; clicking document text dismisses via
        // `DocumentWidget` in one click.
        if let Some(ref menu) = self.block_menu
            && menu.pane_id == pane_id
        {
            let (vp_w, vp_h, selected_count, uniform_type) = active_tab_arc
                .and_then(|arc| arc.lock().ok())
                .map_or((1200.0, 800.0, 1usize, Some(BlockType::Text)), |t| {
                    let indices: Vec<usize> = if t.selected_blocks.is_empty() {
                        vec![menu.block_idx]
                    } else {
                        t.selected_blocks.iter().copied().collect()
                    };
                    let count = indices.len().max(1);
                    let utype = t.doc.lock().ok().and_then(|d| {
                        let first = indices
                            .first()
                            .copied()
                            .filter(|&i| i < d.block_count())
                            .map(|i| d.block(i).data.block_type())?;
                        let all_same = indices
                            .iter()
                            .all(|&i| i < d.block_count() && d.block(i).data.block_type() == first);
                        all_same.then_some(first)
                    });
                    (t.last_viewport_width, t.last_viewport_height, count, utype)
                });
            let min_menu_x = 44.0_f32;
            let px = menu.x.clamp(min_menu_x, (vp_w - 316.0).max(min_menu_x));
            let py = menu.y.clamp(16.0, (vp_h - 350.0).max(16.0));
            layers = layers.push(
                pin(opaque(self.view_block_menu(
                    menu,
                    selected_count,
                    uniform_type,
                )))
                .x(px)
                .y(py),
            );
        }

        // Left-margin 6-dot drag gripper (`⋮⋮`): rendered above `block_menu` so dragging blocks
        // (including dragging a whole multi-block selection from its top selected block) works
        // even while the Block Action Menu is open.
        if !is_dragging
            && self.block_drag.is_none()
            && !self.settings_open
            && !self.file_menu_open
            && self.kill_ring_picker.is_none()
            && self.insert_picker.is_none()
            && self.context_menu.is_none()
            && let Some((hp, cached_br)) = self.hovered_block
            && hp == pane_id
            && let Some((br, is_selected)) = active_tab_arc
                .and_then(|arc| arc.lock().ok())
                .and_then(|t| {
                    resolve_gripper_target(
                        cached_br,
                        &t.visible_blocks,
                        &t.selected_blocks,
                        self.shift_held,
                    )
                })
        {
            let grip_x = (br.x - 32.0).max(4.0);
            let grip_y = br.grip_y.max(4.0);
            let grip_icon = icons::icon_svg(
                icons::GRIP_SVG,
                14.0,
                rgba(if is_selected { p.accent } else { p.muted_ink }),
            );
            let grip_visual = container(grip_icon)
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(24.0))
                .center_x(Length::Fixed(22.0))
                .center_y(Length::Fixed(24.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(rgba(if is_selected {
                        p.selection
                    } else {
                        p.chrome_bg
                    }))),
                    border: Border {
                        color: rgba(if is_selected { p.accent } else { p.border }),
                        width: 1.0,
                        radius: 5.0.into(),
                    },
                    ..container::Style::default()
                });
            let grip_btn = mouse_area(grip_visual)
                .interaction(if self.shift_held {
                    mouse::Interaction::Pointer
                } else {
                    mouse::Interaction::Grab
                })
                .on_press(Message::BlockGripperPress(
                    pane_id,
                    br.block_idx,
                    (grip_x + 28.0).max(44.0),
                    grip_y,
                ));
            layers = layers.push(pin(grip_btn).x(grip_x).y(grip_y));
        }

        // Floating Right-Click Context Menu.
        if let Some(ref cm) = self.context_menu
            && cm.pane_id == pane_id
        {
            let dismiss_bg = mouse_area(
                container(space::horizontal())
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::DismissOverlay);
            let (vp_w, vp_h) = active_tab_arc
                .and_then(|arc| arc.lock().ok())
                .map_or((1200.0, 800.0), |t| {
                    (t.last_viewport_width, t.last_viewport_height)
                });
            let px = cm.x.clamp(12.0, (vp_w - 220.0).max(12.0));
            let py = cm.y.clamp(12.0, (vp_h - 270.0).max(12.0));
            layers = layers.push(dismiss_bg);
            layers = layers.push(pin(opaque(self.view_context_menu(cm))).x(px).y(py));
        }

        // Show translucent edge split drop zones over every pane while dragging a tab.
        let can_drop_onto_pane = self.dragging_tab.as_ref().is_some_and(|drag| {
            drag.from_pane != pane_id
                || self
                    .workspace
                    .tabs_of(drag.from_pane)
                    .is_some_and(|t| t.len() > 1)
        });
        if can_drop_onto_pane {
            layers = layers.push(self.view_split_drop_overlay(pane_id));
        }

        let clipped_layers = container(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true);

        let pane_body: Element<'_, Message> = if let Some(bar) = tab_bar {
            column![bar, hairline_h(p.border), clipped_layers]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            clipped_layers.into()
        };

        container(pane_body)
            .id(Id::from(format!("workspace-pane-{}", pane_id.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_insert_picker<'a>(&'a self, picker: &'a InsertPickerState) -> Element<'a, Message> {
        let p = self.theme.palette();
        let all = BlockType::insertable_all();
        let mut grid = column![
            text("Insert block").size(11.0).color(rgba(p.muted_ink)),
            hairline_h(p.border),
        ]
        .spacing(5);

        for pair in all.chunks(2) {
            let mut r = row![].spacing(4);
            for &bt in pair {
                let badge = container(text(bt.short_badge()).size(10.5).color(rgba(p.accent)))
                    .width(Length::Fixed(28.0))
                    .center_x(Length::Fixed(28.0))
                    .padding([2, 3])
                    .style(move |_| container::Style {
                        background: Some(Background::Color(rgba(p.chrome_bg))),
                        border: Border {
                            radius: 4.0.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    });
                let item = button(
                    row![badge, text(bt.display_name()).size(12.0).color(rgba(p.ink))]
                        .spacing(7)
                        .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([5, 7])
                .style(move |_, status| menu_row_style(status, p))
                .on_press(Message::InsertBlockType(
                    picker.pane_id,
                    picker.after_block,
                    bt,
                ));
                r = r.push(item);
            }
            grid = grid.push(r);
        }

        container(grid)
            .width(Length::Fixed(316.0))
            .padding(10)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    fn view_block_menu<'a>(
        &'a self,
        menu: &'a BlockMenuState,
        selected_count: usize,
        uniform_type: Option<BlockType>,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let mut col = column![].spacing(6);
        if selected_count > 1 {
            col = col.push(
                row![
                    text(format!("{selected_count} blocks selected"))
                        .size(11.5)
                        .color(rgba(p.accent)),
                    space::horizontal(),
                    text("Hold Shift to add")
                        .size(10.0)
                        .color(rgba(p.muted_ink)),
                ]
                .align_y(Alignment::Center),
            );
            col = col.push(hairline_h(p.border));
        }

        col = col
            .push(
                row![
                    action_btn(
                        "Duplicate",
                        Message::BlockMenuDuplicate(menu.pane_id, menu.block_idx),
                        p,
                    ),
                    action_btn(
                        "Delete",
                        Message::BlockMenuDelete(menu.pane_id, menu.block_idx),
                        p,
                    ),
                ]
                .spacing(6),
            )
            .push(hairline_h(p.border))
            .push(text("Turn into").size(11.0).color(rgba(p.muted_ink)));

        for pair in BlockType::convertible_all().chunks(2) {
            let mut r = row![].spacing(4);
            for &bt in pair {
                let active = uniform_type == Some(bt);
                let badge = container(text(bt.short_badge()).size(10.5).color(rgba(if active {
                    p.accent
                } else {
                    p.muted_ink
                })))
                .width(Length::Fixed(28.0))
                .center_x(Length::Fixed(28.0))
                .padding([2, 3])
                .style(move |_| container::Style {
                    background: Some(Background::Color(rgba(if active {
                        p.selection
                    } else {
                        p.chrome_bg
                    }))),
                    border: Border {
                        radius: 4.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                });
                let item = button(
                    row![
                        badge,
                        text(bt.display_name()).size(12.0).color(rgba(if active {
                            p.accent
                        } else {
                            p.ink
                        })),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([5, 7])
                .style(move |_, status| {
                    if active {
                        pill_toggle_style(true, status, p)
                    } else {
                        menu_row_style(status, p)
                    }
                })
                .on_press(Message::BlockMenuConvert(
                    menu.pane_id,
                    menu.block_idx,
                    bt,
                ));
                r = r.push(item);
            }
            col = col.push(r);
        }

        if selected_count == 1 {
            col = col.push(hairline_h(p.border)).push(
                text("Hold Shift + click handles to select more")
                    .size(10.0)
                    .color(rgba(p.muted_ink)),
            );
        }

        container(col)
            .width(Length::Fixed(300.0))
            .padding(10)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    fn view_context_menu<'a>(&'a self, cm: &'a ContextMenuState) -> Element<'a, Message> {
        let p = self.theme.palette();
        let menu_item = |label: &'static str, shortcut: &'static str, msg: Option<Message>| {
            let enabled = msg.is_some();
            let fg = if enabled { p.ink } else { p.dimmed_ink };
            let mut btn = button(
                row![
                    text(label).size(12.0).color(rgba(fg)),
                    space::horizontal(),
                    text(shortcut).size(10.5).color(rgba(p.muted_ink)),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .style(move |_, status| {
                if enabled {
                    menu_row_style(status, p)
                } else {
                    ghost_button_style(p.dimmed_ink)
                }
            });
            if let Some(m) = msg {
                btn = btn.on_press(m);
            }
            btn
        };

        let is_emacs = self.keymap_mode == KeymapMode::Emacs;
        let mut items = column![].spacing(2);

        if let Some(ref hit) = cm.spell_hit {
            if hit.suggestions.is_empty() {
                items = items.push(
                    container(
                        text("No spelling suggestions")
                            .size(11.5)
                            .color(rgba(p.muted_ink)),
                    )
                    .padding([4, 10]),
                );
            } else {
                for sugg in &hit.suggestions {
                    let s_label = sugg.clone();
                    let btn = button(
                        row![
                            text(s_label).size(12.0).color(rgba(p.accent)),
                            space::horizontal(),
                            text("Replace").size(10.0).color(rgba(p.muted_ink)),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([5, 10])
                    .style(move |_, status| menu_row_style(status, p))
                    .on_press(Message::ApplySpellSuggestion {
                        block: hit.block,
                        raw_range: hit.raw_range.clone(),
                        word: hit.word.clone(),
                        replacement: sugg.clone(),
                    });
                    items = items.push(btn);
                }
            }
            let add_btn = button(
                text(format!("Add \"{}\" to dictionary", truncate(&hit.word, 18)))
                    .size(11.5)
                    .color(rgba(p.ink)),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .style(move |_, status| menu_row_style(status, p))
            .on_press(Message::AddWordToDictionary(hit.word.clone()));
            let ignore_btn = button(
                text("Ignore in session")
                    .size(11.5)
                    .color(rgba(p.muted_ink)),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .style(move |_, status| menu_row_style(status, p))
            .on_press(Message::IgnoreWordInSession(hit.word.clone()));

            items = items
                .push(hairline_h(p.border))
                .push(add_btn)
                .push(ignore_btn)
                .push(hairline_h(p.border));
        }

        items = items
            .push(menu_item(
                "Cut",
                if is_emacs { "C-w" } else { "Ctrl+X" },
                cm.has_selection.then_some(Message::ContextCut),
            ))
            .push(menu_item(
                "Copy",
                if is_emacs { "M-w" } else { "Ctrl+C" },
                cm.has_selection.then_some(Message::ContextCopy),
            ))
            .push(menu_item(
                "Paste",
                if is_emacs { "C-y" } else { "Ctrl+V" },
                Some(Message::ContextPaste),
            ))
            .push(menu_item(
                "Select All",
                if is_emacs { "C-x h" } else { "Ctrl+Shift+A" },
                Some(Message::ContextSelectAll),
            ))
            .push(hairline_h(p.border))
            .push(menu_item(
                "Undo",
                if is_emacs { "C-/" } else { "Ctrl+Z" },
                Some(Message::ContextUndo),
            ))
            .push(menu_item(
                "Redo",
                if is_emacs { "C-g C-/" } else { "Ctrl+Y" },
                Some(Message::ContextRedo),
            ))
            .push(hairline_h(p.border))
            .push(menu_item(
                "Insert Citation…",
                "[@",
                Some(Message::ContextInsertCitation),
            ));

        container(items)
            .width(Length::Fixed(232.0))
            .padding(6)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    fn view_split_drop_overlay(&self, pane_id: PaneId) -> Element<'_, Message> {
        let p = self.theme.palette();
        let make_zone = |zone: DropZone, label: &'static str, w: Length, h: Length| {
            let hovered = self.hovered_drop == Some((pane_id, zone));
            let slug = match zone {
                DropZone::Top => "top",
                DropZone::Bottom => "bottom",
                DropZone::Left => "left",
                DropZone::Right => "right",
                DropZone::Center => "center",
                DropZone::TabSlot(_) => "slot",
            };
            let box_el = container(text(label).size(12.0).color(rgba(if hovered {
                p.paper
            } else {
                p.accent
            })))
            .id(Id::from(format!("drop-zone-{}-{slug}", pane_id.0)))
            .width(w)
            .height(h)
            .center_x(w)
            .center_y(h)
            .style(move |_| {
                let mut accent = rgba(p.accent);
                accent.a = if hovered { 0.45 } else { 0.10 };
                container::Style {
                    background: Some(Background::Color(accent)),
                    border: Border {
                        color: rgba(p.accent),
                        width: if hovered { 2.0 } else { 1.0 },
                        radius: 4.0.into(),
                    },
                    ..container::Style::default()
                }
            });
            mouse_area(box_el)
                .on_enter(Message::TabHoverDrop(Some((pane_id, zone))))
                .on_exit(Message::TabHoverDrop(None))
                .on_release(Message::TabDropOn(pane_id, zone))
        };

        column![
            make_zone(
                DropZone::Top,
                "Split Top",
                Length::Fill,
                Length::FillPortion(2)
            ),
            row![
                make_zone(
                    DropZone::Left,
                    "Split Left",
                    Length::FillPortion(2),
                    Length::Fill
                ),
                make_zone(
                    DropZone::Center,
                    "Move Tab Here",
                    Length::FillPortion(6),
                    Length::Fill
                ),
                make_zone(
                    DropZone::Right,
                    "Split Right",
                    Length::FillPortion(2),
                    Length::Fill
                ),
            ]
            .height(Length::FillPortion(6))
            .width(Length::Fill),
            make_zone(
                DropZone::Bottom,
                "Split Bottom",
                Length::Fill,
                Length::FillPortion(2)
            ),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_citation_autocomplete<'a>(&'a self, ac: &'a AutocompleteState) -> Element<'a, Message> {
        let p = self.theme.palette();
        let query_preview = truncate(&ac.trigger.query, 34);

        let mut list = column![
            row![
                text(format!("Cite: [@{query_preview}"))
                    .size(11.0)
                    .color(rgba(p.muted_ink)),
                space::horizontal(),
                text("Tab / Enter to insert")
                    .size(10.0)
                    .wrapping(text::Wrapping::None)
                    .color(rgba(p.muted_ink)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            hairline_h(p.border),
        ]
        .spacing(4);

        let mut rows: Vec<(usize, AutocompleteRowSpec<'_>)> = Vec::with_capacity(ac.total_items());
        if let Some(ref manual) = ac.manual_link {
            let note = if let Some(ref doi) = manual.link.doi {
                Some(format!("Adds to library · DOI {}", truncate(doi, 34)))
            } else {
                Some("Adds to library".to_owned())
            };
            rows.push((
                0,
                AutocompleteRowSpec {
                    domain: &manual.link.domain,
                    title: &manual.link.fallback_title,
                    cite_key: &manual.preview_cite_key,
                    source_tag: "New link",
                    note,
                    badge: Some("New"),
                },
            ));
        }

        let offset = ac.manual_offset();
        for (idx, hit) in ac.hits.iter().enumerate() {
            let item_idx = offset + idx;
            let source_tag = if hit.is_bookmark { "★" } else { "History" };
            let note = (!hit.used_in_docs.is_empty())
                .then(|| format!("Cited in: {}", hit.used_in_docs.join(", ")));
            let badge = (ac.exact_url_match && idx == 0).then_some("In library");
            rows.push((
                item_idx,
                AutocompleteRowSpec {
                    domain: &hit.domain,
                    title: &hit.title,
                    cite_key: &hit.cite_key,
                    source_tag,
                    note,
                    badge,
                },
            ));
        }

        if rows.is_empty() {
            list = list.push(
                column![
                    text("No matching history or bookmarks")
                        .size(12.0)
                        .color(rgba(p.muted_ink)),
                    text("Paste or type any URL or DOI after [@ to add it to your library.")
                        .size(10.5)
                        .color(rgba(p.muted_ink)),
                ]
                .spacing(3)
                .padding([4, 2]),
            );
        } else {
            for (item_idx, spec) in rows {
                list =
                    list.push(self.view_autocomplete_row(item_idx, item_idx == ac.selected, spec));
            }
        }

        container(list)
            .width(Length::Fixed(460.0))
            .padding(8)
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(p.paper))),
                border: Border {
                    color: rgba(p.border),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
                    offset: Vector::new(0.0, 4.0),
                    blur_radius: 16.0,
                },
                ..container::Style::default()
            })
            .into()
    }

    fn view_autocomplete_row<'a>(
        &'a self,
        item_idx: usize,
        selected: bool,
        spec: AutocompleteRowSpec<'a>,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let mut item_col = column![
            text(truncate(spec.title, 48)).size(12.5).color(rgba(p.ink)),
            text(format!(
                "@{} · {} · {}",
                spec.cite_key,
                truncate(spec.domain, 26),
                spec.source_tag
            ))
            .size(10.5)
            .color(rgba(p.muted_ink)),
        ]
        .spacing(2);

        if let Some(note) = spec.note {
            item_col = item_col.push(text(note).size(10.0).color(rgba(p.accent)));
        }

        let mut row_inner = row![self.view_domain_icon(spec.domain), item_col]
            .spacing(9)
            .align_y(Alignment::Center);

        if let Some(label) = spec.badge {
            let pill = container(
                text(label)
                    .size(10.0)
                    .wrapping(text::Wrapping::None)
                    .color(rgba(p.accent)),
            )
            .padding([2, 6])
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(p.selection))),
                border: Border {
                    color: rgba(p.border),
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            });
            row_inner = row_inner.push(space::horizontal()).push(pill);
        }

        button(row_inner)
            .width(Length::Fill)
            .padding([5, 8])
            .style(move |_, _| button::Style {
                background: Some(Background::Color(if selected {
                    rgba(p.selection)
                } else {
                    Color::TRANSPARENT
                })),
                text_color: rgba(p.ink),
                border: Border {
                    radius: 4.0.into(),
                    ..Border::default()
                },
                ..button::Style::default()
            })
            .on_press(Message::AcceptAutocompleteIndex(item_idx))
            .into()
    }

    fn view_right_inspector(&self, drawer: RightDrawer) -> Element<'_, Message> {
        let p = self.theme.palette();
        let spell_issue_count = if self.spellcheck_enabled {
            self.services.spell_cache.doc_issues().len()
        } else {
            0
        };

        let top_header = container(
            row![
                icon_chrome_btn(
                    icons::PANEL_RIGHT_SVG,
                    16.0,
                    true,
                    Message::ToggleRightPanel,
                    p,
                ),
                self.view_titlebar_drag_spacer(),
                self.view_window_controls(),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(40.0))
        .padding(Padding {
            top: 0.0,
            right: 10.0,
            bottom: 0.0,
            left: 10.0,
        })
        .width(Length::Fill)
        .align_y(Alignment::Center);

        let inspector_tab = |target: RightDrawer,
                             id_str: &'static str,
                             icon_bytes: &'static [u8],
                             label: &'static str,
                             badge_count: usize|
         -> Element<'_, Message> {
            let active = drawer == target;
            let fg = rgba(if active { p.accent } else { p.muted_ink });
            let mut inner = row![
                icons::icon_svg(icon_bytes, 13.5, fg),
                text(label)
                    .size(11.5)
                    .wrapping(text::Wrapping::None)
                    .color(fg),
            ]
            .spacing(5)
            .align_y(Alignment::Center);
            if badge_count > 0 {
                inner = inner.push(
                    container(text(format!("{badge_count}")).size(9.5).color(Color::WHITE))
                        .padding([1, 5])
                        .style(move |_| container::Style {
                            background: Some(Background::Color(rgba(p.spell_error))),
                            border: Border {
                                radius: 8.0.into(),
                                ..Border::default()
                            },
                            ..container::Style::default()
                        }),
                );
            }
            container(
                button(container(inner).width(Length::Fill).center_x(Length::Fill))
                    .width(Length::Fill)
                    .padding([6, 6])
                    .style(move |_, status| pill_toggle_style(active, status, p))
                    .on_press(Message::SelectRightDrawer(target)),
            )
            .id(Id::new(id_str))
            .width(Length::Fill)
            .into()
        };

        let tabs = row![
            inspector_tab(
                RightDrawer::DocumentCitations,
                "inspector-tab-citations",
                icons::BOOK_OPEN_SVG,
                "Citations",
                0,
            ),
            inspector_tab(
                RightDrawer::AllBookmarks,
                "inspector-tab-library",
                icons::LIBRARY_SVG,
                "Library",
                0,
            ),
            inspector_tab(
                RightDrawer::Spelling,
                "inspector-tab-spelling",
                icons::SPELL_CHECK_SVG,
                "Spelling",
                spell_issue_count,
            ),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match drawer {
            RightDrawer::DocumentCitations => self.view_document_citations_drawer(),
            RightDrawer::AllBookmarks => self.view_all_bookmarks_drawer(),
            RightDrawer::Spelling => self.view_spelling_drawer(),
        };

        container(
            column![
                top_header,
                hairline_h(p.border),
                container(tabs).padding([8, 10]),
                hairline_h(p.border),
                container(body)
                    .padding([12, 14])
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(372.0))
        .height(Length::Fill)
        .style(move |_| flat_surface(p.chrome_bg))
        .into()
    }

    fn view_document_citations_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let Some(doc) = self.active_document() else {
            return text("No active document").size(12.0).into();
        };
        let styles = CitationStyle::all().map(StyleChoice);
        let placements = [
            PlacementChoice(BibliographyPlacement::Bibliography),
            PlacementChoice(BibliographyPlacement::Footnote),
        ];

        let is_custom = doc.has_custom_citation_settings
            || doc.citation_style != self.citation_style
            || doc.placement != self.placement;
        let scope_header: Element<'_, Message> = row![
            text("This document").size(11.0).color(rgba(p.muted_ink)),
            space::horizontal(),
            if is_custom {
                quiet_btn(
                    "Reset to default",
                    false,
                    Message::ResetDocumentCitationsToDefault,
                    p,
                )
            } else {
                text("Default").size(10.5).color(rgba(p.muted_ink)).into()
            },
        ]
        .align_y(Alignment::Center)
        .into();

        let mut col = column![
            scope_header,
            pick_list(
                styles,
                Some(StyleChoice(doc.citation_style)),
                Message::SelectDocumentCitationStyle,
            )
            .width(Length::Fill)
            .text_size(12.0)
            .padding([6, 10])
            .style(move |_, status| pick_list_style(status, p))
            .menu_style(move |_| pick_list_menu_style(p)),
            pick_list(
                placements,
                Some(PlacementChoice(doc.placement)),
                Message::SelectDocumentPlacement,
            )
            .width(Length::Fill)
            .text_size(12.0)
            .padding([6, 10])
            .style(move |_, status| pick_list_style(status, p))
            .menu_style(move |_| pick_list_menu_style(p)),
            hairline_h(p.border),
        ]
        .spacing(8);

        if doc.citations.is_empty() {
            col = col.push(
                text("No citations in this document yet. Type [@ anywhere in the editor to search and insert from your bookmarks.")
                    .size(12.0)
                    .color(rgba(p.muted_ink)),
            );
        } else {
            let mut entries_col = column![].spacing(4);
            for (idx, entry) in doc.formatted.entries.iter().enumerate() {
                let first_block = doc
                    .citations
                    .iter()
                    .find(|o| o.items.iter().any(|t| t.key == entry.cite_key))
                    .map_or(0, |o| o.block_idx);
                let occ_count = doc
                    .citations
                    .iter()
                    .filter(|o| o.items.iter().any(|t| t.key == entry.cite_key))
                    .count();

                let item = column![
                    row![
                        text(format!("[{}] @{}", entry.number, entry.cite_key))
                            .size(12.0)
                            .color(rgba(p.accent)),
                        space::horizontal(),
                        text(format!("{occ_count}×"))
                            .size(11.0)
                            .color(rgba(p.muted_ink)),
                    ],
                    text(&entry.formatted_text).size(12.0).color(rgba(p.ink)),
                    row![
                        quiet_btn("Jump", false, Message::JumpToBlock(first_block), p),
                        quiet_btn(
                            "Enrich",
                            false,
                            Message::TriggerEnrich(entry.cite_key.clone()),
                            p
                        ),
                        quiet_btn(
                            "Edit",
                            false,
                            Message::OpenCitationEditor(entry.cite_key.clone()),
                            p
                        ),
                    ]
                    .spacing(4),
                ]
                .spacing(5)
                .padding(Padding {
                    top: 8.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 0.0,
                });
                entries_col = entries_col.push(item);
                if idx + 1 < doc.formatted.entries.len() {
                    entries_col = entries_col.push(hairline_h(p.border));
                }
            }
            col = col.push(scrollable(entries_col).height(Length::Fill));
        }

        col.height(Length::Fill).into()
    }

    fn view_all_bookmarks_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let snap = self.search_index.load();
        let total_synced = snap.len();
        let page_hits = self.bookmarks_page_hits.clone();

        let count = page_hits.len();
        let mut list = column![].spacing(2);
        for (idx, hit) in page_hits.into_iter().enumerate() {
            let meta_line = if hit.is_bookmark && hit.visit_count > 0 {
                format!(
                    "★ · {} · {} visits",
                    truncate(&hit.domain, 24),
                    hit.visit_count
                )
            } else if hit.is_bookmark {
                format!("★ Bookmark · {}", truncate(&hit.domain, 28))
            } else if hit.visit_count > 1 {
                format!("{} · {} visits", truncate(&hit.domain, 26), hit.visit_count)
            } else {
                truncate(&hit.domain, 36)
            };

            let header = row![
                self.view_domain_icon(&hit.domain),
                column![
                    text(truncate(&hit.title, 42)).size(12.5).color(rgba(p.ink)),
                    text(meta_line).size(10.5).color(rgba(p.muted_ink)),
                ]
                .spacing(2),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            let mut row_col = column![header].spacing(4);

            if !hit.folder.is_empty() {
                row_col = row_col.push(text(hit.folder).size(10.0).color(rgba(p.muted_ink)));
            }

            if !hit.used_in_docs.is_empty() {
                let mut tags_row = row![].spacing(4);
                for doc_tag in hit.used_in_docs.iter().take(3) {
                    let pill = container(text(doc_tag.clone()).size(10.0).color(rgba(p.accent)))
                        .padding([2, 6])
                        .style(move |_| container::Style {
                            background: Some(Background::Color(rgba(p.selection))),
                            border: Border {
                                radius: 10.0.into(),
                                ..Border::default()
                            },
                            ..container::Style::default()
                        });
                    tags_row = tags_row.push(pill);
                }
                row_col = row_col.push(tags_row);
            }

            row_col = row_col.push(
                row![
                    quiet_btn(
                        "Cite",
                        false,
                        Message::CiteBookmarkKey(hit.cite_key.clone()),
                        p
                    ),
                    quiet_btn(
                        "Enrich",
                        false,
                        Message::TriggerEnrich(hit.cite_key.clone()),
                        p
                    ),
                    quiet_btn("Edit", false, Message::OpenCitationEditor(hit.cite_key), p),
                    space::horizontal(),
                    quiet_btn("Forget", false, Message::ForgetUrl(hit.url.clone()), p),
                    quiet_btn("Site", false, Message::ForgetDomain(hit.domain), p),
                ]
                .spacing(3)
                .align_y(Alignment::Center),
            );

            list = list.push(
                container(row_col)
                    .padding(Padding {
                        top: 8.0,
                        right: 12.0,
                        bottom: 8.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            );
            if idx + 1 < count {
                list = list.push(hairline_h(p.border));
            }
        }

        let filter_row = row![
            segment_btn(
                "All",
                self.library_filter == LibraryFilter::All,
                Message::SetLibraryFilter(LibraryFilter::All),
                p,
            ),
            segment_btn(
                "History",
                self.library_filter == LibraryFilter::History,
                Message::SetLibraryFilter(LibraryFilter::History),
                p,
            ),
            segment_btn(
                "Bookmarks",
                self.library_filter == LibraryFilter::Bookmarks,
                Message::SetLibraryFilter(LibraryFilter::Bookmarks),
                p,
            ),
        ]
        .spacing(4);

        let pager = row![
            text(format!(
                "{} archived · page {}",
                total_synced,
                self.bookmarks_page + 1
            ))
            .size(11.0)
            .color(rgba(p.muted_ink)),
            space::horizontal(),
            quiet_btn("Prev", false, Message::BookmarksPageStep(-1), p),
            quiet_btn("Next", false, Message::BookmarksPageStep(1), p),
        ]
        .align_y(Alignment::Center)
        .spacing(4);

        column![
            text_input(
                "Search history and bookmarks by title or URL...",
                &self.bookmarks_query
            )
            .id(Id::new("bookmarks-search"))
            .on_input(Message::BookmarksQueryChanged)
            .size(12.5)
            .padding([7, 10])
            .style(move |_, status| text_input_style(status, p)),
            filter_row,
            pager,
            hairline_h(p.border),
            scrollable(list).height(Length::Fill),
        ]
        .spacing(8)
        .height(Length::Fill)
        .into()
    }

    fn view_outline_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let Some(doc) = self.active_document() else {
            return text("No active document").size(12.0).into();
        };
        if doc.headings.is_empty() {
            return container(
                text("Add a # heading to navigate your document.")
                    .size(11.5)
                    .color(rgba(p.muted_ink)),
            )
            .padding([8, 6])
            .into();
        }
        let mut list = column![].spacing(2);
        for h in doc.headings.iter().take(200) {
            let indent = (h.level.saturating_sub(1) as f32) * 12.0;
            let font_sz = if h.level == 1 { 12.5 } else { 12.0 };
            let fg = if h.level == 1 { p.ink } else { p.muted_ink };
            let btn = button(text(&h.title).size(font_sz).color(rgba(fg)))
                .width(Length::Fill)
                .padding(Padding {
                    top: 6.0,
                    right: 8.0,
                    bottom: 6.0,
                    left: 8.0 + indent,
                })
                .style(move |_, status| menu_row_style(status, p))
                .on_press(Message::JumpToBlock(h.block_idx));
            list = list.push(btn);
        }
        scrollable(list).height(Length::Fill).into()
    }

    fn view_spelling_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let issues = self.services.spell_cache.doc_issues();
        let minimap = self.services.spell_cache.minimap();
        let total = issues.len();

        let status_label = if !self.spellcheck_enabled {
            "Spellcheck is paused".to_owned()
        } else if self.services.spell_dict.is_empty() {
            "Dictionary not loaded".to_owned()
        } else if total == 0 {
            "No spelling issues".to_owned()
        } else if let Some(idx) = self.focused_spell_issue_idx.filter(|&i| i < total) {
            format!("Issue {} of {total}", idx + 1)
        } else {
            format!(
                "{total} spelling issue{}",
                if total == 1 { "" } else { "s" }
            )
        };

        let header_row = row![
            text(status_label)
                .size(12.0)
                .color(rgba(if total > 0 && self.spellcheck_enabled {
                    p.spell_error
                } else {
                    p.muted_ink
                })),
            space::horizontal(),
            quiet_btn(
                if self.spellcheck_enabled {
                    "Pause"
                } else {
                    "Enable"
                },
                !self.spellcheck_enabled,
                Message::ToggleSpellcheck,
                p,
            ),
        ]
        .align_y(Alignment::Center)
        .spacing(6);

        let nav_row = row![
            quiet_btn(
                "Prev",
                false,
                Message::StepSpellingIssue { forward: false },
                p
            ),
            quiet_btn(
                "Next",
                false,
                Message::StepSpellingIssue { forward: true },
                p
            ),
            space::horizontal(),
            action_btn("Fix", Message::AutoCorrectFocusedIssue, p),
            quiet_btn("Fix All", false, Message::AutoCorrectAllIssues, p),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let hint_row = text("F7 / Shift+F7 step · Tab fixes active word")
            .size(10.0)
            .color(rgba(p.muted_ink));

        let mut col = column![header_row, nav_row, hint_row, hairline_h(p.border)].spacing(8);

        if self.spellcheck_enabled && !issues.is_empty() {
            let focus_idx = self
                .focused_spell_issue_idx
                .filter(|&i| i < issues.len())
                .unwrap_or(0);
            let focused = &issues[focus_idx];
            let suggestions = self.suggest_for_word(&focused.word, 3);

            let mut sugg_row = row![].spacing(4);
            if suggestions.is_empty() {
                sugg_row =
                    sugg_row.push(text("No suggestions").size(11.0).color(rgba(p.muted_ink)));
            } else {
                for s in suggestions {
                    let s_label = truncate(&s, 22);
                    sugg_row = sugg_row.push(
                        button(
                            text(s_label)
                                .size(11.0)
                                .wrapping(text::Wrapping::None)
                                .color(rgba(p.accent)),
                        )
                        .padding([3, 7])
                        .style(move |_, status| pill_toggle_style(false, status, p))
                        .on_press(Message::ApplySpellSuggestion {
                            block: focused.block,
                            raw_range: focused.raw_range.clone(),
                            word: focused.word.clone(),
                            replacement: s,
                        }),
                    );
                }
            }

            let card = container(
                column![
                    row![
                        text(truncate(&focused.word, 26))
                            .size(13.0)
                            .color(rgba(p.spell_error)),
                        space::horizontal(),
                        quiet_btn(
                            "Add",
                            false,
                            Message::AddWordToDictionary(focused.word.clone()),
                            p,
                        ),
                        quiet_btn(
                            "Ignore",
                            false,
                            Message::IgnoreWordInSession(focused.word.clone()),
                            p,
                        ),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                    sugg_row,
                ]
                .spacing(6),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(p.paper))),
                border: Border {
                    color: rgba(p.border),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            });
            col = col.push(card);
        }

        let map_widget: Element<'_, Message> = SpellingMinimap::new(
            minimap,
            issues,
            self.focused_spell_issue_idx,
            p,
            Message::FocusSpellingIssueAt,
            Message::JumpToBlock,
        )
        .into();

        col = col.push(
            scrollable(map_widget)
                .id(Id::new("spelling-minimap-scroll"))
                .height(Length::Fill)
                .width(Length::Fill),
        );

        col.height(Length::Fill).into()
    }

    fn view_kill_ring_picker<'a>(
        &'a self,
        picker: &'a KillRingPickerState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let matches = self
            .workspace
            .active_tab_of(picker.pane_id)
            .and_then(|t| self.tab_models.get(&t.tab_id))
            .and_then(|arc| arc.lock().ok())
            .map(|tab| tab.session.kill_ring.fuzzy_search(&picker.query))
            .unwrap_or_default();

        let first_pick = matches.first().map(|m| m.index);
        let mut input = text_input("Fuzzy search Emacs kill ring...", &picker.query)
            .id(Id::new("kill-ring-search"))
            .on_input(Message::KillRingQueryChanged)
            .size(13.0)
            .padding(8)
            .style(move |_, status| text_input_style(status, p));
        if let Some(idx) = first_pick {
            input = input.on_submit(Message::KillRingPick(idx));
        }

        let mut list = column![].spacing(4);
        if matches.is_empty() {
            list = list.push(
                text("Kill ring is empty or has no matches.")
                    .size(12.0)
                    .color(rgba(p.muted_ink)),
            );
        } else {
            for m in matches.into_iter().take(12) {
                let preview = truncate(&m.text.replace('\n', " ↵ "), 82);
                let btn = button(
                    row![
                        text(format!("#{}", m.index + 1))
                            .size(11.0)
                            .color(rgba(p.accent)),
                        text(preview).size(12.5).color(rgba(p.ink)),
                    ]
                    .spacing(8),
                )
                .width(Length::Fill)
                .padding([6, 8])
                .style(move |_, _| ghost_button_style(p.ink))
                .on_press(Message::KillRingPick(m.index));
                list = list.push(btn);
            }
        }

        let modal = container(
            column![
                row![
                    text("Emacs Kill Ring (C-c y / M-y)")
                        .size(13.0)
                        .color(rgba(p.accent)),
                    space::horizontal(),
                    quiet_btn("Close", false, Message::CloseKillRingPicker, p),
                ]
                .align_y(Alignment::Center),
                input,
                hairline_h(p.border),
                scrollable(list).height(Length::Fixed(280.0)),
            ]
            .spacing(8),
        )
        .width(Length::Fixed(540.0))
        .padding(14)
        .style(move |_| elevated_popover_style(p));

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::CloseKillRingPicker);

        let centered = container(opaque(modal))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        stack![backdrop, centered].into()
    }

    fn view_status_hud(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let (words, paragraphs) = self
            .active_document()
            .map_or((0, 0), |d| (d.word_count, d.paragraph_count));
        let percent = self
            .active_tab_model()
            .and_then(|arc| arc.lock().ok().map(|t| t.progress_percent()))
            .unwrap_or(0);
        let pages = if words == 0 { 0 } else { words.div_ceil(250) };
        let read_mins = if words == 0 { 0 } else { words.div_ceil(230) };
        let today = self.words_typed_today;

        let word_label = if words == 1 { "word" } else { "words" };
        let para_label = if paragraphs == 1 {
            "paragraph"
        } else {
            "paragraphs"
        };
        let page_label = if pages == 1 { "page" } else { "pages" };

        let metrics = format!(
            "{percent}%  ·  {words} {word_label}  ·  {paragraphs} {para_label}  ·  {pages} {page_label}  ·  {read_mins} min read  ·  {today} typed today"
        );

        let (transient, is_accent) = if let Some(ref q) = self.active_isearch {
            (format!("I-search: {q}"), true)
        } else if let Some(prefix) = self.active_prefix {
            (
                match prefix {
                    KeyPrefix::CtrlX => "C-x-".into(),
                    KeyPrefix::CtrlC => "C-c-".into(),
                },
                true,
            )
        } else if let Some(ref drag) = self.dragging_tab {
            (
                format!("Drop '{}' on a tab bar or pane edge", drag.title),
                true,
            )
        } else {
            (self.status_toast.clone(), false)
        };

        let mut hud = row![
            text(metrics).size(11.5).color(rgba(p.muted_ink)),
            space::horizontal(),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if !transient.is_empty() {
            hud = hud.push(text(transient).size(11.5).color(rgba(if is_accent {
                p.accent
            } else {
                p.muted_ink
            })));
        }

        container(hud)
            .padding([5, 16])
            .width(Length::Fill)
            .style(move |_| flat_surface(p.chrome_bg))
            .into()
    }
}

fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn load_document_from_text(path: Option<&PathBuf>, contents: &str) -> DocumentBuffer {
    let is_folio = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("folio"));
    if is_folio && let Ok(doc) = DocumentBuffer::from_folio_json(contents) {
        return doc;
    }
    if contents.trim_start().starts_with('{')
        && let Ok(doc) = DocumentBuffer::from_folio_json(contents)
    {
        return doc;
    }
    DocumentBuffer::from_markdown(contents)
}

fn rgba(c: [f32; 4]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], c[3])
}

fn flat_surface(bg: [f32; 4]) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(bg))),
        ..container::Style::default()
    }
}

fn hairline_h<'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(move |_| flat_surface(border_col))
        .into()
}

fn subtle_v_sep<'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fixed(16.0))
        .style(move |_| flat_surface(border_col))
        .into()
}

fn chrome_toggle_style(
    active: bool,
    status: button::Status,
    p: crate::theme::ThemePalette,
) -> button::Style {
    let bg = if active {
        Some(Background::Color(rgba(p.selection)))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(rgba(p.code_bg)))
    } else {
        None
    };
    button::Style {
        background: bg,
        text_color: rgba(if active { p.accent } else { p.muted_ink }),
        border: Border {
            color: if active {
                rgba(p.accent)
            } else {
                Color::TRANSPARENT
            },
            width: if active { 1.0 } else { 0.0 },
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

fn icon_chrome_btn<'a>(
    svg_bytes: &'static [u8],
    size: f32,
    active: bool,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let icon_col = rgba(if active { p.accent } else { p.muted_ink });
    button(icons::icon_svg(svg_bytes, size, icon_col))
        .padding([6, 7])
        .style(move |_, status| chrome_toggle_style(active, status, p))
        .on_press(msg)
        .into()
}

fn hairline_v<'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fill)
        .style(move |_| flat_surface(border_col))
        .into()
}

fn elevated_popover_style(p: crate::theme::ThemePalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(p.paper))),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
        ..container::Style::default()
    }
}

fn ghost_button_style(text_col: [f32; 4]) -> button::Style {
    button::Style {
        background: None,
        text_color: rgba(text_col),
        border: Border::default(),
        ..button::Style::default()
    }
}

fn menu_row_style(status: button::Status, p: crate::theme::ThemePalette) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => {
            Some(Background::Color(rgba(p.code_bg)))
        }
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: rgba(p.ink),
        border: Border {
            radius: 6.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

fn settings_nav_style(
    active: bool,
    status: button::Status,
    p: crate::theme::ThemePalette,
) -> button::Style {
    let bg = if active {
        Some(Background::Color(rgba(p.selection)))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(rgba(p.code_bg)))
    } else {
        None
    };
    button::Style {
        background: bg,
        text_color: rgba(if active { p.accent } else { p.ink }),
        border: Border {
            radius: 7.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

fn checkbox_style(status: checkbox::Status, p: crate::theme::ThemePalette) -> checkbox::Style {
    let (is_checked, hovered) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true),
        checkbox::Status::Disabled { is_checked } => (is_checked, false),
    };
    checkbox::Style {
        background: Background::Color(if is_checked {
            rgba(p.accent)
        } else if hovered {
            rgba(p.chrome_bg)
        } else {
            rgba(p.paper)
        }),
        icon_color: Color::WHITE,
        border: Border {
            color: if is_checked || hovered {
                rgba(p.accent)
            } else {
                rgba(p.border)
            },
            width: 1.25,
            radius: 4.0.into(),
        },
        text_color: Some(rgba(p.ink)),
    }
}

fn radio_style(status: radio::Status, p: crate::theme::ThemePalette) -> radio::Style {
    let (is_selected, hovered) = match status {
        radio::Status::Active { is_selected } => (is_selected, false),
        radio::Status::Hovered { is_selected } => (is_selected, true),
    };
    radio::Style {
        background: Background::Color(if hovered {
            rgba(if is_selected {
                p.selection
            } else {
                p.chrome_bg
            })
        } else {
            rgba(p.paper)
        }),
        dot_color: rgba(p.accent),
        border_width: if is_selected { 1.5 } else { 1.25 },
        border_color: if is_selected || hovered {
            rgba(p.accent)
        } else {
            rgba(p.muted_ink)
        },
        text_color: Some(rgba(p.ink)),
    }
}

fn pill_toggle_style(
    active: bool,
    status: button::Status,
    p: crate::theme::ThemePalette,
) -> button::Style {
    let bg = if active {
        rgba(p.selection)
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        rgba(p.code_bg)
    } else {
        rgba(p.chrome_bg)
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: rgba(if active { p.accent } else { p.ink }),
        border: Border {
            color: if active {
                rgba(p.accent)
            } else {
                Color::TRANSPARENT
            },
            width: if active { 1.0 } else { 0.0 },
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

fn segment_btn<'a>(
    label: &'a str,
    active: bool,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label)
            .size(11.5)
            .color(rgba(if active { p.accent } else { p.ink })),
    )
    .width(Length::Fill)
    .padding([6, 10])
    .style(move |_, status| pill_toggle_style(active, status, p))
    .on_press(msg)
    .into()
}

fn action_btn<'a>(
    label: &'a str,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(text(label).size(11.5).color(rgba(p.ink)))
        .padding([5, 11])
        .style(move |_, status| pill_toggle_style(false, status, p))
        .on_press(msg)
        .into()
}

fn pick_list_style(status: pick_list::Status, p: crate::theme::ThemePalette) -> pick_list::Style {
    let border_col = match status {
        pick_list::Status::Hovered | pick_list::Status::Opened { .. } => rgba(p.accent),
        _ => rgba(p.border),
    };
    pick_list::Style {
        text_color: rgba(p.ink),
        placeholder_color: rgba(p.muted_ink),
        handle_color: rgba(p.muted_ink),
        background: Background::Color(rgba(p.chrome_bg)),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 6.0.into(),
        },
    }
}

fn pick_list_menu_style(p: crate::theme::ThemePalette) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(rgba(p.paper)),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: rgba(p.ink),
        selected_text_color: rgba(p.accent),
        selected_background: Background::Color(rgba(p.selection)),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 14.0,
        },
    }
}

fn text_input_style(
    status: text_input::Status,
    p: crate::theme::ThemePalette,
) -> text_input::Style {
    let border_col = match status {
        text_input::Status::Focused { .. } => rgba(p.accent),
        _ => rgba(p.border),
    };
    text_input::Style {
        background: Background::Color(rgba(p.paper)),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 6.0.into(),
        },
        icon: rgba(p.muted_ink),
        placeholder: rgba(p.muted_ink),
        value: rgba(p.ink),
        selection: rgba(p.selection),
    }
}

fn quiet_btn<'a>(
    label: &'a str,
    active: bool,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label)
            .size(12.0)
            .color(rgba(if active { p.accent } else { p.muted_ink })),
    )
    .padding([4, 8])
    .style(move |_, status| {
        let bg = if active {
            Some(Background::Color(rgba(p.selection)))
        } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
            Some(Background::Color(rgba(p.code_bg)))
        } else {
            None
        };
        button::Style {
            background: bg,
            text_color: rgba(if active { p.accent } else { p.ink }),
            border: Border {
                radius: 6.0.into(),
                ..Border::default()
            },
            ..button::Style::default()
        }
    })
    .on_press(msg)
    .into()
}

fn citation_items_equal(a: &[CitationOccurrence], b: &[CitationOccurrence]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.items == y.items)
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn default_welcome_markdown() -> String {
    String::from(
        "# Welcome to Folio\n\n\
         Folio is a native block-based Markdown writer for long-form essays and academic manuscripts. \
         Place the cursor inside any **bold**, *italic*, or `code` span to edit its raw Markdown \
         in place, and move outside to read clean typeset prose.\n\n\
         ## Print Typography and Mathematics\n\n\
         Every paragraph uses OpenType ligatures, Liang dictionary hyphenation, optical hanging \
         punctuation, and Knuth-Plass line breaking in **iA Writer Quattro**, **iA Writer Duospace**, \
         **iA Writer Mono**, or **STIX Two Text**.\n\n\
         Inline math such as $E = mc^2$ renders through the GPU glyph atlas using STIX Two Math, \
         and display equations sit centered on the page:\n\n\
         $$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$\n\n\
         > Good typography makes structure visible before a reader notices the formatting.\n\n\
         ## Blocks, Emacs Editing, and Citations\n\n\
         - Hover over any block to reorder it with the left drag gripper, click the gripper to turn it into another block type, or click the `+` bar below it to insert a new block.\n\n\
         - Type Markdown shortcuts like `# `, `- `, `1. `, `> `, `---`, `$$`, or triple backticks at the start of a text block.\n\n\
         - Move with `C-f`, `C-b`, `C-n`, `C-p`, `C-a`, `C-e`, `M-f`, and `M-b`, or select across blocks with `Shift+Arrow` and click-drag.\n\n\
         - Kill and yank with `C-k`, `C-w`, `M-w`, `C-y`, `M-y`, search the kill ring with `C-c y`, and undo losslessly with `C-/`.\n\n\
         1. Press `Enter` at the end of a block to create the next block automatically.\n\n\
         2. Press `Enter` at the start of a block to insert a blank block above it.\n\n\
         3. Type `[@` anywhere to search synced browser bookmarks and press `Tab` to insert an MLA or Chicago citation.\n\n\
         ```rust\n\
         fn hello_folio(blocks: usize) {\n\
             println!(\"Ready with {blocks} typed blocks.\");\n\
         }\n\
         ```\n\n\
         | Shortcut | Action |\n\
         | --- | --- |\n\
         | `C-c c` | Toggle Document Citations drawer |\n\
         | `C-c b` | Toggle Library drawer |\n\
         | `C-c o` | Toggle Heading Outline drawer |\n\
         | `C-c y` | Open Fuzzy Kill Ring picker |\n",
    )
}
