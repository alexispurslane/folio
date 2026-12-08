//! Folio Iced 0.14 application shell integrating draggable split-pane tabs,
//! direct wgpu `DocumentWidget` panes, WAL-safe Firefox bookmark sync,
//! `[@` fuzzy citation autocomplete, Hayagriva MLA/Chicago live formatting,
//! Document Citations & windowed All Bookmarks drawers, and Emacs kill-ring search.

use crate::doc_widget::{DocumentSignal, DocumentWidget, LiveTabModel, SharedRenderServices};
use crate::render_list::FocusDimmingMode;
use crate::theme::PaperTheme;
use crate::wgpu_doc::SharedGlyphAtlas;
use crate::workspace::{DocId, DropZone, PaneId, PaneNode, SplitAxis, TabId, WorkspaceLayout};
use arc_swap::ArcSwap;
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationSearchIndex, CitationStore, CitationStyle,
    FirefoxSyncWatcher, FormattedDocumentCitations, MetadataUpdate, SearchHit,
    discover_firefox_profiles, export_bibtex, export_csl_json, export_hayagriva_yaml, export_html,
    fetch_url_metadata, format_document_citations,
};
use folio_core::{
    CitationOccurrence, CitationTrigger, DocumentBuffer, EditorCommand, HeadingEntry, KeyPrefix,
    KeymapMode, extract_document_citations, extract_headings, upsert_managed_bibliography,
};
use folio_typo::{
    AlignmentMode, ArticleFont, FontLibrary, HeightConvergenceWorker, MathLayoutEngine,
    ParagraphLayoutEngine, RasterMode, Rect, TypographyConfig,
};
use iced::widget::{
    Id, button, column, container, mouse_area, opaque, operation, pick_list, pin, row, rule,
    scrollable, space, stack, svg, text, text_input,
};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Font, Length, Padding, Shadow,
    Subscription, Task, Theme, Vector, event, keyboard, mouse, time,
};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BOOKMARKS_PAGE_SIZE: usize = 25;

/// Crisp 24x24 single-stroke gear icon (Lucide geometry) for the tab-bar settings button.
const GEAR_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/></svg>"#;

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
    .centered();

    if let Some(bytes) = ui_font_bytes {
        app = app
            .font(Cow::Owned((*bytes).clone()))
            .default_font(Font::with_name(ui_family_static));
    }

    app.run()
}

/// Which structured side drawer is currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightDrawer {
    DocumentCitations,
    AllBookmarks,
    HeadingOutline,
}

/// Active tab drag state while dragging a tab pill across panes or drop zones.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DraggedTab {
    from_pane: PaneId,
    from_tab_idx: usize,
    title: String,
}

/// Active `[@` fuzzy citation autocomplete popup state.
#[derive(Debug, Clone)]
struct AutocompleteState {
    pane_id: PaneId,
    trigger: CitationTrigger,
    caret_rect: Rect,
    hits: Vec<SearchHit>,
    selected: usize,
}

/// Active floating Emacs kill-ring fuzzy picker (`C-c y` or `M-y` outside yank chain).
#[derive(Debug, Clone)]
struct KillRingPickerState {
    pane_id: PaneId,
    query: String,
}

/// Inline metadata editor state inside the Document Citations drawer.
#[derive(Debug, Clone)]
struct CitationEditorState {
    cite_key: String,
    title: String,
    authors: String,
    date: String,
    publisher: String,
    doi: String,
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

    // File & export actions
    OpenFileDialog,
    SaveActiveDocument,
    ExportBibtex,
    ExportCslJson,
    ExportHayagrivaYaml,
    ExportHtml,

    // Typography, focus, and citation preferences
    SelectArticleFont(FontChoice),
    SelectTheme(ThemeChoice),
    SelectCitationStyle(StyleChoice),
    SelectPlacement(PlacementChoice),
    SetAlignment(AlignmentMode),
    ToggleAlignment,
    ToggleRasterMode,
    CycleFocusDimming,
    ToggleTypewriter,
    ToggleKeymap,
    ToggleChrome,
    StepFontSize(f32),
    StepMeasure(f32),

    // Drawers & centered settings popover
    ToggleDrawer(RightDrawer),
    ToggleSettings,
    CloseSettings,
    DismissOverlay,
    JumpToByte(usize),
    BookmarksQueryChanged(String),
    BookmarksPageStep(isize),
    CiteBookmarkKey(String),

    // Autocomplete & enrichment
    AcceptAutocompleteIndex(usize),
    CloseAutocomplete,
    TriggerEnrich(String),
    EnrichmentFinished {
        cite_key: String,
        result: Result<MetadataUpdate, String>,
    },

    // Citation metadata editor
    OpenCitationEditor(String),
    CloseCitationEditor,
    EditorTitleChanged(String),
    EditorAuthorsChanged(String),
    EditorDateChanged(String),
    EditorPublisherChanged(String),
    EditorDoiChanged(String),
    SaveCitationEditor,

    // Kill ring fuzzy picker (`C-c y` / `M-y`)
    KillRingQueryChanged(String),
    KillRingPick(usize),
    CloseKillRingPicker,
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
    pub search_index: Arc<ArcSwap<CitationSearchIndex>>,
    _firefox_watcher: Option<FirefoxSyncWatcher>,
    http_client: reqwest::Client,

    pub theme: PaperTheme,
    pub typo: TypographyConfig,
    pub raster_mode: RasterMode,
    pub focus_dimming: FocusDimmingMode,
    pub typewriter_scroll: bool,
    pub keymap_mode: KeymapMode,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,

    active_drawer: Option<RightDrawer>,
    settings_open: bool,
    editor_has_focus: bool,
    words_typed_today: u64,
    dragging_tab: Option<DraggedTab>,
    hovered_drop: Option<(PaneId, DropZone)>,
    autocomplete: Option<AutocompleteState>,
    kill_ring_picker: Option<KillRingPickerState>,
    editing_citation: Option<CitationEditorState>,

    bookmarks_query: String,
    bookmarks_page: usize,
    active_prefix: Option<KeyPrefix>,
    active_isearch: Option<String>,
    status_toast: String,
}

impl FolioApp {
    fn boot(fonts: FontLibrary, cli_paths: Vec<PathBuf>) -> (Self, Task<Message>) {
        let math_engine = fonts
            .math_font_data
            .as_ref()
            .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
        let layout_engine = ParagraphLayoutEngine::new(fonts);
        let services = Arc::new(SharedRenderServices {
            layout: Mutex::new(layout_engine),
            math: math_engine,
            atlas: SharedGlyphAtlas(Arc::new(Mutex::new(folio_typo::GlyphAtlas::new(2048, 2048)))),
            inline_citation_labels: Mutex::new(HashMap::new()),
            observed_scale: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
        });

        let height_worker = HeightConvergenceWorker::spawn();

        // Open persistent local SQLite citation store (falling back to in-memory cleanly).
        let store = dirs::data_local_dir()
            .map(|d| d.join("folio").join("citations.sqlite"))
            .and_then(|p| CitationStore::open(&p).ok())
            .unwrap_or_else(|| {
                CitationStore::open_in_memory().expect("in-memory SQLite store must initialize")
            });
        let initial_entries = store.list_all_with_usage().unwrap_or_default();
        let words_typed_today = store.words_typed_today().unwrap_or(0);
        let citation_store = Arc::new(Mutex::new(store));
        let search_index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
            initial_entries,
        )));

        // Spawn WAL-safe Firefox bookmark watcher on a background thread.
        let profiles = discover_firefox_profiles();
        let firefox_watcher = if !profiles.is_empty() {
            let store_bg = Arc::clone(&citation_store);
            let idx_bg = Arc::clone(&search_index);
            Some(FirefoxSyncWatcher::spawn(profiles, move |raw_bookmarks| {
                if raw_bookmarks.is_empty() {
                    return;
                }
                if let Ok(mut guard) = store_bg.lock()
                    && guard.upsert_firefox_bookmarks(&raw_bookmarks).is_ok()
                    && let Ok(all) = guard.list_all_with_usage()
                {
                    idx_bg.store(Arc::new(CitationSearchIndex::build(all)));
                }
            }))
        } else {
            None
        };

        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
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
                    .unwrap_or("Untitled.md")
                    .to_owned();
                let id = DocId(next_doc_id);
                next_doc_id += 1;
                (id, title, DocumentBuffer::from_markdown(&text), Some(path.clone()))
            } else {
                let id = DocId(next_doc_id);
                next_doc_id += 1;
                (
                    id,
                    "Welcome.md".to_owned(),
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
        let first_paragraphs = count_paragraphs(&first_buf);
        let first_headings = extract_headings(&first_buf);
        let first_cites = extract_document_citations(&first_buf);
        let first_arc = Arc::new(Mutex::new(first_buf));

        height_worker.submit(
            first_arc.lock().expect("doc lock").snapshot(),
            TypographyConfig::default(),
        );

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
            },
        );
        tab_models.insert(
            first_tab_id,
            Arc::new(Mutex::new(LiveTabModel::new(
                first_doc_id.0,
                first_arc,
                KeymapMode::Emacs,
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
            search_index,
            _firefox_watcher: firefox_watcher,
            http_client,
            theme: PaperTheme::PaperLight,
            typo: TypographyConfig::default(),
            raster_mode: RasterMode::Grayscale,
            focus_dimming: FocusDimmingMode::Off,
            typewriter_scroll: false,
            keymap_mode: KeymapMode::Emacs,
            citation_style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
            active_drawer: None,
            settings_open: false,
            editor_has_focus: true,
            words_typed_today,
            dragging_tab: None,
            hovered_drop: None,
            autocomplete: None,
            kill_ring_picker: None,
            editing_citation: None,
            bookmarks_query: String::new(),
            bookmarks_page: 0,
            active_prefix: None,
            active_isearch: None,
            status_toast: String::new(),
        };

        // Open any additional CLI paths as tabs in the root pane.
        let root_pane = app.workspace.focused_pane;
        for extra in cli_paths.into_iter().skip(1) {
            app.open_path_in_pane(root_pane, extra);
        }

        app.refresh_document_citations(first_doc_id, false);
        (app, Task::none())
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
        let mut subs = vec![time::every(Duration::from_millis(75)).map(|_| Message::ConvergenceTick)];

        // Clear drag state if the mouse button is released outside a valid drop target.
        if self.dragging_tab.is_some() {
            subs.push(event::listen_with(|ev, _status, _id| match ev {
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    Some(Message::TabDragCancel)
                }
                _ => None,
            }));
        }

        // Dismiss modal popovers or autocomplete cleanly on Escape.
        if self.settings_open || self.kill_ring_picker.is_some() || self.autocomplete.is_some() {
            subs.push(event::listen_with(|ev, _status, _id| match ev {
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                }) => Some(Message::DismissOverlay),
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
                Task::none()
            }

            Message::Document(sig) => self.handle_document_signal(sig),

            Message::NewTabInPane(pane_id) => {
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
                Task::none()
            }

            Message::SelectTab(pane_id, idx) => {
                self.workspace.select_tab(pane_id, idx);
                self.autocomplete = None;
                self.sync_active_inline_labels();
                Task::none()
            }

            Message::CloseTab(pane_id, idx) => {
                if let Some(removed) = self.workspace.close_tab(pane_id, idx) {
                    self.tab_models.remove(&removed.tab_id);
                }
                self.autocomplete = None;
                Task::none()
            }

            Message::TabDragStart(pane_id, tab_idx, title) => {
                self.workspace.select_tab(pane_id, tab_idx);
                self.dragging_tab = Some(DraggedTab {
                    from_pane: pane_id,
                    from_tab_idx: tab_idx,
                    title,
                });
                self.hovered_drop = None;
                Task::none()
            }

            Message::TabHoverDrop(target) => {
                if self.dragging_tab.is_some() {
                    self.hovered_drop = target;
                }
                Task::none()
            }

            Message::TabDropOn(to_pane, zone) => {
                if let Some(drag) = self.dragging_tab.take() {
                    let _ = self
                        .workspace
                        .drop_tab(drag.from_pane, drag.from_tab_idx, to_pane, zone);
                }
                self.hovered_drop = None;
                Task::none()
            }

            Message::TabDragCancel => {
                self.dragging_tab = None;
                self.hovered_drop = None;
                Task::none()
            }

            Message::OpenFileDialog => {
                self.settings_open = false;
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Markdown", &["md", "markdown", "txt"])
                    .pick_file()
                {
                    let pane = self.workspace.focused_pane;
                    self.open_path_in_pane(pane, path);
                }
                Task::none()
            }

            Message::SaveActiveDocument => {
                self.settings_open = false;
                self.save_active_document();
                Task::none()
            }

            Message::ExportBibtex => {
                self.settings_open = false;
                self.export_active(ExportFormat {
                    label: "BibTeX",
                    ext: "bib",
                });
                Task::none()
            }
            Message::ExportCslJson => {
                self.settings_open = false;
                self.export_active(ExportFormat {
                    label: "CSL-JSON",
                    ext: "json",
                });
                Task::none()
            }
            Message::ExportHayagrivaYaml => {
                self.settings_open = false;
                self.export_active(ExportFormat {
                    label: "Hayagriva YAML",
                    ext: "yaml",
                });
                Task::none()
            }
            Message::ExportHtml => {
                self.settings_open = false;
                self.export_active(ExportFormat {
                    label: "HTML Essay",
                    ext: "html",
                });
                Task::none()
            }

            Message::SelectArticleFont(FontChoice(font)) => {
                self.typo.article_font = font;
                self.resubmit_active_convergence();
                Task::none()
            }

            Message::SelectTheme(ThemeChoice(theme)) => {
                self.theme = theme;
                Task::none()
            }

            Message::SelectCitationStyle(StyleChoice(style)) => {
                self.citation_style = style;
                self.reformat_all_open_documents();
                Task::none()
            }

            Message::SelectPlacement(PlacementChoice(placement)) => {
                self.placement = placement;
                self.reformat_all_open_documents();
                Task::none()
            }

            Message::SetAlignment(mode) => {
                if self.typo.alignment != mode {
                    self.typo.alignment = mode;
                    self.resubmit_active_convergence();
                }
                Task::none()
            }

            Message::ToggleAlignment => {
                self.typo.alignment = match self.typo.alignment {
                    AlignmentMode::Justified => AlignmentMode::RaggedRight,
                    AlignmentMode::RaggedRight => AlignmentMode::Justified,
                };
                self.resubmit_active_convergence();
                Task::none()
            }

            Message::ToggleRasterMode => {
                self.raster_mode = match self.raster_mode {
                    RasterMode::Grayscale => RasterMode::LcdSubpixel,
                    RasterMode::LcdSubpixel => RasterMode::Grayscale,
                };
                Task::none()
            }

            Message::CycleFocusDimming => {
                self.focus_dimming = match self.focus_dimming {
                    FocusDimmingMode::Off => FocusDimmingMode::Paragraph,
                    FocusDimmingMode::Paragraph => FocusDimmingMode::Sentence,
                    FocusDimmingMode::Sentence => FocusDimmingMode::Off,
                };
                Task::none()
            }

            Message::ToggleTypewriter => {
                self.typewriter_scroll = !self.typewriter_scroll;
                Task::none()
            }

            Message::ToggleKeymap => {
                self.keymap_mode = match self.keymap_mode {
                    KeymapMode::Emacs => KeymapMode::Cua,
                    KeymapMode::Cua => KeymapMode::Emacs,
                };
                for tab_arc in self.tab_models.values() {
                    if let Ok(mut tab) = tab_arc.lock() {
                        tab.keymap.set_mode(self.keymap_mode);
                    }
                }
                self.status_toast = match self.keymap_mode {
                    KeymapMode::Emacs => "Switched to Emacs keybindings".into(),
                    KeymapMode::Cua => "Switched to standard CUA keybindings".into(),
                };
                Task::none()
            }

            Message::ToggleChrome | Message::ToggleSettings => {
                self.settings_open = !self.settings_open;
                if !self.settings_open {
                    self.editor_has_focus = true;
                }
                Task::none()
            }

            Message::CloseSettings => {
                self.settings_open = false;
                self.editor_has_focus = true;
                Task::none()
            }

            Message::DismissOverlay => {
                if self.kill_ring_picker.is_some() {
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
                self.resubmit_active_convergence();
                Task::none()
            }

            Message::StepMeasure(delta) => {
                self.typo.measure_px = (self.typo.measure_px + delta).clamp(440.0, 960.0);
                self.resubmit_active_convergence();
                Task::none()
            }

            Message::ToggleDrawer(drawer) => {
                self.settings_open = false;
                self.active_drawer = if self.active_drawer == Some(drawer) {
                    None
                } else {
                    Some(drawer)
                };
                if self.active_drawer == Some(RightDrawer::HeadingOutline)
                    && let Some(doc_id) = self.active_doc_id()
                    && let Some(open) = self.documents.get_mut(&doc_id)
                    && let Ok(buf) = open.doc.lock()
                {
                    open.headings = extract_headings(&buf);
                }
                if self.active_drawer == Some(RightDrawer::AllBookmarks) {
                    self.editor_has_focus = false;
                    return operation::focus(Id::new("bookmarks-search"));
                }
                self.editor_has_focus = true;
                Task::none()
            }

            Message::JumpToByte(byte_offset) => {
                self.editor_has_focus = true;
                if let Some(tab_arc) = self.active_tab_model()
                    && let Ok(mut tab) = tab_arc.lock()
                {
                    let doc_arc = Arc::clone(&tab.doc);
                    if let Ok(doc) = doc_arc.lock() {
                        let clamped = byte_offset.min(doc.len_bytes());
                        tab.session.cursor = clamped;
                        tab.session.mark = None;
                        let block_idx = doc.block_at_byte(clamped);
                        tab.scroll_y = (doc.block_y_offset(block_idx) - 96.0).max(0.0);
                    }
                }
                Task::none()
            }

            Message::BookmarksQueryChanged(q) => {
                self.bookmarks_query = q;
                self.bookmarks_page = 0;
                Task::none()
            }

            Message::BookmarksPageStep(delta) => {
                let next = (self.bookmarks_page as isize + delta).max(0) as usize;
                self.bookmarks_page = next;
                Task::none()
            }

            Message::CiteBookmarkKey(cite_key) => self.insert_citation_at_active_cursor(&cite_key),

            Message::AcceptAutocompleteIndex(idx) => self.accept_autocomplete(idx),

            Message::CloseAutocomplete => {
                self.autocomplete = None;
                Task::none()
            }

            Message::TriggerEnrich(cite_key) => self.spawn_enrichment(&cite_key),

            Message::EnrichmentFinished { cite_key, result } => {
                match result {
                    Ok(patch) => {
                        if let Ok(mut store) = self.citation_store.lock() {
                            let _ = store.update_metadata(&cite_key, &patch);
                            if let Ok(all) = store.list_all_with_usage() {
                                self.search_index
                                    .store(Arc::new(CitationSearchIndex::build(all)));
                            }
                        }
                        self.reformat_all_open_documents();
                        self.status_toast = format!("Enriched metadata for @{cite_key}");
                    }
                    Err(err) => {
                        self.status_toast = format!("Offline fallback for @{cite_key}: {err}");
                    }
                }
                Task::none()
            }

            Message::OpenCitationEditor(cite_key) => {
                if let Ok(store) = self.citation_store.lock()
                    && let Ok(Some(cite)) = store.get_by_key(&cite_key)
                {
                    self.editor_has_focus = false;
                    self.editing_citation = Some(CitationEditorState {
                        cite_key: cite.cite_key,
                        title: cite.title,
                        authors: cite.authors.join("; "),
                        date: cite.date.unwrap_or_default(),
                        publisher: cite.publisher.unwrap_or_default(),
                        doi: cite.doi.unwrap_or_default(),
                    });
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
            Message::EditorPublisherChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.publisher = v;
                }
                Task::none()
            }
            Message::EditorDoiChanged(v) => {
                if let Some(ref mut ed) = self.editing_citation {
                    ed.doi = v;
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
                        enriched: Some(true),
                    };
                    if let Ok(mut store) = self.citation_store.lock() {
                        let _ = store.update_metadata(&ed.cite_key, &patch);
                        if let Ok(all) = store.list_all_with_usage() {
                            self.search_index
                                .store(Arc::new(CitationSearchIndex::build(all)));
                        }
                    }
                    self.reformat_all_open_documents();
                    self.editor_has_focus = true;
                    self.status_toast = format!("Saved citation metadata for @{}", ed.cite_key);
                }
                Task::none()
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

    fn handle_document_signal(&mut self, sig: DocumentSignal) -> Task<Message> {
        match sig {
            DocumentSignal::Focused { pane_id } => {
                self.workspace.focused_pane = PaneId(pane_id);
                self.settings_open = false;
                self.editor_has_focus = true;
                self.sync_active_inline_labels();
                Task::none()
            }

            DocumentSignal::Unfocused { .. } => {
                self.editor_has_focus = false;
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
                    let hits = self.search_index.load().search(&trig.query, 6);
                    self.autocomplete = Some(AutocompleteState {
                        pane_id: PaneId(pane_id),
                        trigger: trig,
                        caret_rect,
                        hits,
                        selected: 0,
                    });
                } else {
                    self.autocomplete = None;
                }
                Task::none()
            }

            DocumentSignal::AutocompleteMove { delta, .. } => {
                if let Some(ref mut ac) = self.autocomplete
                    && !ac.hits.is_empty()
                {
                    let len = ac.hits.len() as isize;
                    ac.selected = (ac.selected as isize + delta).rem_euclid(len) as usize;
                }
                Task::none()
            }

            DocumentSignal::AcceptCitationAutocomplete { .. } => {
                let idx = self.autocomplete.as_ref().map_or(0, |a| a.selected);
                self.accept_autocomplete(idx)
            }

            DocumentSignal::DocumentMutated {
                doc_id, word_count, ..
            } => {
                let id = DocId(doc_id);
                let delta_words = self
                    .documents
                    .get(&id)
                    .map_or(0, |open| word_count.saturating_sub(open.word_count));
                if let Some(open) = self.documents.get_mut(&id) {
                    open.word_count = word_count;
                    if let Ok(buf) = open.doc.lock() {
                        open.paragraph_count = count_paragraphs(&buf);
                    }
                    open.dirty = true;
                }
                self.record_typed_words(delta_words as u64);
                self.workspace.update_doc_meta(id, None, true);
                self.refresh_document_citations(id, false);
                Task::none()
            }

            DocumentSignal::AppCommand { pane_id, command } => {
                let pid = PaneId(pane_id);
                match command {
                    EditorCommand::SaveFile => {
                        self.save_active_document();
                    }
                    EditorCommand::OpenFile => {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Markdown", &["md", "markdown", "txt"])
                            .pick_file()
                        {
                            self.open_path_in_pane(pid, path);
                        }
                    }
                    EditorCommand::SplitPaneBelow => {
                        self.split_pane_sharing_active_doc(pid, SplitAxis::Horizontal);
                    }
                    EditorCommand::SplitPaneRight => {
                        self.split_pane_sharing_active_doc(pid, SplitAxis::Vertical);
                    }
                    EditorCommand::ClosePane => {
                        let _ = self.workspace.close_pane(pid);
                    }
                    EditorCommand::KeepOnlyPane => {
                        self.workspace.keep_only_pane(pid);
                    }
                    EditorCommand::FocusNextPane => {
                        let _ = self.workspace.focus_next_pane();
                        self.sync_active_inline_labels();
                    }
                    EditorCommand::NextTab => {
                        let _ = self.workspace.cycle_next_tab(pid);
                        self.sync_active_inline_labels();
                    }
                    EditorCommand::CloseTab => {
                        if let Some(tabs) = self.workspace.tabs_of(pid)
                            && !tabs.is_empty()
                            && let Some(active) = self.workspace.active_tab_of(pid).cloned()
                            && let Some(idx) = tabs.iter().position(|t| t.tab_id == active.tab_id)
                            && let Some(removed) = self.workspace.close_tab(pid, idx)
                        {
                            self.tab_models.remove(&removed.tab_id);
                        }
                    }
                    EditorCommand::ToggleCitationsDrawer => {
                        return self.update(Message::ToggleDrawer(RightDrawer::DocumentCitations));
                    }
                    EditorCommand::ToggleBookmarksDrawer => {
                        return self.update(Message::ToggleDrawer(RightDrawer::AllBookmarks));
                    }
                    EditorCommand::ToggleOutlineDrawer => {
                        return self.update(Message::ToggleDrawer(RightDrawer::HeadingOutline));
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

    fn accept_autocomplete(&mut self, hit_idx: usize) -> Task<Message> {
        let Some(ac) = self.autocomplete.take() else {
            return Task::none();
        };
        let Some(hit) = ac.hits.get(hit_idx) else {
            return Task::none();
        };
        let cite_key = hit.cite_key.clone();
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
                let start = ac.trigger.replace_range.start.min(doc.len_bytes());
                let end = ac.trigger.replace_range.end.min(doc.len_bytes());
                let cursor_before = tab.session.cursor;
                doc.replace_range(start..end, &replacement, cursor_before);
                tab.session.cursor = start + replacement.len();
                tab.session.mark = None;
            }
        }

        self.mark_document_dirty(tab_entry.doc_id);
        self.refresh_document_citations(tab_entry.doc_id, true);
        self.maybe_enrich_on_first_cite(&cite_key)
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
        self.refresh_document_citations(tab_entry.doc_id, true);
        self.maybe_enrich_on_first_cite(cite_key)
    }

    fn maybe_enrich_on_first_cite(&mut self, cite_key: &str) -> Task<Message> {
        let needs_enrich = self
            .citation_store
            .lock()
            .ok()
            .and_then(|s| s.get_by_key(cite_key).ok().flatten())
            .is_some_and(|c| !c.enriched);
        if needs_enrich {
            self.spawn_enrichment(cite_key)
        } else {
            Task::none()
        }
    }

    fn spawn_enrichment(&mut self, cite_key: &str) -> Task<Message> {
        let url_opt = self
            .citation_store
            .lock()
            .ok()
            .and_then(|s| s.get_by_key(cite_key).ok().flatten())
            .map(|c| c.url);
        let Some(url) = url_opt else {
            return Task::none();
        };
        let client = self.http_client.clone();
        let key_owned = cite_key.to_owned();
        self.status_toast = format!("Enriching metadata for @{cite_key}...");
        Task::perform(
            async move {
                let res = fetch_url_metadata(&client, &url)
                    .await
                    .map_err(|e| e.to_string());
                (key_owned, res)
            },
            |(cite_key, result)| Message::EnrichmentFinished { cite_key, result },
        )
    }

    fn refresh_document_citations(&mut self, doc_id: DocId, rewrite_managed_block: bool) {
        let Some(open) = self.documents.get_mut(&doc_id) else {
            return;
        };
        let usage_tag = open.usage_tag();

        let occs = if let Ok(buf) = open.doc.lock() {
            open.word_count = buf.total_words();
            open.paragraph_count = count_paragraphs(&buf);
            open.headings = extract_headings(&buf);
            extract_document_citations(&buf)
        } else {
            return;
        };

        let keys: Vec<String> = occs
            .iter()
            .flat_map(|o| o.items.iter().map(|i| i.key.clone()))
            .collect();

        let mut library_map: HashMap<String, BookmarkCitation> = HashMap::new();
        if let Ok(mut store) = self.citation_store.lock() {
            let _ = store.record_document_citations(&usage_tag, &keys);
            if let Ok(all) = store.list_all_with_usage() {
                for c in &all {
                    library_map.insert(c.cite_key.clone(), c.clone());
                }
                self.search_index
                    .store(Arc::new(CitationSearchIndex::build(all)));
            }
        }

        let formatted =
            format_document_citations(&occs, &library_map, self.citation_style, self.placement);

        if rewrite_managed_block
            && let Ok(mut buf) = open.doc.lock()
        {
            upsert_managed_bibliography(&mut buf, &formatted.managed_markdown);
            open.word_count = buf.total_words();
        }

        open.citations = occs;
        open.formatted = formatted;

        if self.active_doc_id() == Some(doc_id) {
            self.sync_active_inline_labels();
        }
    }

    fn reformat_all_open_documents(&mut self) {
        let doc_ids: Vec<DocId> = self.documents.keys().copied().collect();
        for id in doc_ids {
            let has_cites = self
                .documents
                .get(&id)
                .is_some_and(|d| !d.citations.is_empty());
            self.refresh_document_citations(id, has_cites);
        }
    }

    fn sync_active_inline_labels(&self) {
        let Some(doc) = self.active_document() else {
            return;
        };
        let mut map = HashMap::new();
        for (occ, label) in doc
            .citations
            .iter()
            .zip(doc.formatted.inline_labels.iter())
        {
            let sig: String = occ
                .items
                .iter()
                .map(|i| i.key.as_str())
                .collect::<Vec<_>>()
                .join(";");
            map.insert(sig, label.clone());
        }
        if let Ok(mut guard) = self.services.inline_citation_labels.lock() {
            *guard = map;
        }
    }

    fn create_untitled_document(&mut self) -> DocId {
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;
        let title = format!("Untitled-{}.md", id.0);
        let buf = DocumentBuffer::from_markdown("# Untitled\n\n");
        let words = buf.total_words();
        let paragraphs = count_paragraphs(&buf);
        let headings = extract_headings(&buf);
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
            },
        );
        id
    }

    fn open_path_in_pane(&mut self, pane_id: PaneId, path: PathBuf) {
        let Ok(contents) = fs::read_to_string(&path) else {
            self.status_toast = format!("Could not read {}", path.display());
            return;
        };
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.md")
            .to_owned();
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;

        let mut buf = DocumentBuffer::from_markdown(&contents);
        let words = buf.total_words();
        let paragraphs = count_paragraphs(&buf);
        let headings = extract_headings(&buf);
        let cites = extract_document_citations(&buf);
        self.height_worker.submit(buf.snapshot(), self.typo.clone());
        let arc = Arc::new(Mutex::new(buf));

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
            },
        );

        if let Some(tab_id) = self.workspace.open_tab_in_pane(pane_id, id, &title) {
            self.tab_models.insert(
                tab_id,
                Arc::new(Mutex::new(LiveTabModel::new(id.0, arc, self.keymap_mode))),
            );
        }
        self.refresh_document_citations(id, false);
        self.status_toast = format!("Opened {} ({words} words)", path.display());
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
        if let Some((_new_pane, new_tab)) =
            self.workspace.split_pane(pane_id, axis, active.doc_id, title)
        {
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

    fn save_active_document(&mut self) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        // Ensure managed bibliography block is up to date right before saving.
        let has_cites = self
            .documents
            .get(&doc_id)
            .is_some_and(|d| !d.citations.is_empty());
        if has_cites {
            self.refresh_document_citations(doc_id, true);
        }

        let Some(open) = self.documents.get_mut(&doc_id) else {
            return;
        };
        let target_path = if let Some(ref p) = open.path {
            Some(p.clone())
        } else {
            rfd::FileDialog::new()
                .set_file_name(&open.title)
                .add_filter("Markdown", &["md"])
                .save_file()
        };
        let Some(path) = target_path else {
            return;
        };

        let content = open.doc.lock().map(|b| b.text()).unwrap_or_default();
        match fs::write(&path, content) {
            Ok(()) => {
                let new_title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Document.md")
                    .to_owned();
                open.path = Some(path.clone());
                open.title = new_title.clone();
                open.dirty = false;
                self.workspace
                    .update_doc_meta(doc_id, Some(&new_title), false);
                self.status_toast = format!("Saved {}", path.display());
            }
            Err(err) => {
                self.status_toast = format!("Save failed: {err}");
            }
        }
    }

    fn export_active(&mut self, fmt: ExportFormat) {
        let Some(doc) = self.active_document() else {
            return;
        };
        let stem = doc.title.trim_end_matches(".md");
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
                open.paragraph_count = count_paragraphs(&buf);
            }
        }
        self.record_typed_words(delta as u64);
        self.workspace.update_doc_meta(doc_id, None, true);
    }

    fn record_typed_words(&mut self, delta: u64) {
        if delta == 0 {
            return;
        }
        if let Ok(mut store) = self.citation_store.lock()
            && let Ok(total) = store.add_words_typed_today(delta)
        {
            self.words_typed_today = total;
        } else {
            self.words_typed_today = self.words_typed_today.saturating_add(delta);
        }
    }

    fn resubmit_active_convergence(&self) {
        if let Some(open) = self.active_document()
            && let Ok(mut buf) = open.doc.lock()
        {
            self.height_worker.submit(buf.snapshot(), self.typo.clone());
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
        let Ok(store) = self.citation_store.lock() else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for occ in &doc.citations {
            for tok in &occ.items {
                if seen.insert(tok.key.clone())
                    && let Ok(Some(cite)) = store.get_by_key(&tok.key)
                {
                    out.push(cite);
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

        let body: Element<'_, Message> = if let Some(drawer) = self.active_drawer {
            row![
                container(workspace_view)
                    .width(Length::Fill)
                    .height(Length::Fill),
                hairline_v(palette.border),
                container(self.view_drawer(drawer))
                    .width(Length::Fixed(348.0))
                    .height(Length::Fill)
                    .style(move |_| flat_surface(palette.chrome_bg)),
            ]
            .height(Length::Fill)
            .into()
        } else {
            container(workspace_view)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

        let root_col = column![body, hairline_h(palette.border), self.view_status_hud()];

        let base: Element<'_, Message> = container(root_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| flat_surface(palette.paper))
            .into();

        let mut layers = stack![base];

        if self.settings_open {
            layers = layers.push(self.view_settings_popover());
        }

        if let Some(ref picker) = self.kill_ring_picker {
            layers = layers.push(self.view_kill_ring_picker(picker));
        }

        layers.into()
    }

    fn view_settings_popover(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let bookmarks_count = self.search_index.load().len();
        let styles = CitationStyle::all().map(StyleChoice);
        let placements = [
            PlacementChoice(BibliographyPlacement::Bibliography),
            PlacementChoice(BibliographyPlacement::Footnote),
        ];

        let font_btn = |font: ArticleFont, label: &'static str| {
            let active = self.typo.article_font == font;
            segment_btn(
                label,
                active,
                Message::SelectArticleFont(FontChoice(font)),
                p,
            )
        };

        let theme_swatch = |theme: PaperTheme, label: &'static str| {
            let active = self.theme == theme;
            let tp = theme.palette();
            button(
                row![
                    container(
                        space::horizontal()
                            .width(Length::Fixed(10.0))
                            .height(Length::Fixed(10.0)),
                    )
                    .style(move |_| container::Style {
                        background: Some(Background::Color(rgba(tp.paper))),
                        border: Border {
                            color: rgba(tp.ink),
                            width: 1.0,
                            radius: 5.0.into(),
                        },
                        ..container::Style::default()
                    }),
                    text(label)
                        .size(11.5)
                        .color(rgba(if active { p.accent } else { p.ink })),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(move |_, status| pill_toggle_style(active, status, p))
            .on_press(Message::SelectTheme(ThemeChoice(theme)))
        };

        let bookmarks_label = format!("Bookmarks ({bookmarks_count})");

        let panel_body = column![
            row![
                text("Settings").size(15.0).color(rgba(p.ink)),
                space::horizontal(),
                quiet_btn("Close", false, Message::CloseSettings, p),
            ]
            .align_y(Alignment::Center),
            hairline_h(p.border),
            text("File and export").size(11.0).color(rgba(p.muted_ink)),
            row![
                action_btn("Open…", Message::OpenFileDialog, p),
                action_btn("Save", Message::SaveActiveDocument, p),
                space::horizontal(),
                quiet_btn("BibTeX", false, Message::ExportBibtex, p),
                quiet_btn("CSL-JSON", false, Message::ExportCslJson, p),
                quiet_btn("YAML", false, Message::ExportHayagrivaYaml, p),
                quiet_btn("HTML", false, Message::ExportHtml, p),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text("Panels").size(11.0).color(rgba(p.muted_ink)),
            row![
                segment_btn(
                    "Citations",
                    self.active_drawer == Some(RightDrawer::DocumentCitations),
                    Message::ToggleDrawer(RightDrawer::DocumentCitations),
                    p,
                ),
                segment_btn_owned(
                    bookmarks_label,
                    self.active_drawer == Some(RightDrawer::AllBookmarks),
                    Message::ToggleDrawer(RightDrawer::AllBookmarks),
                    p,
                ),
                segment_btn(
                    "Outline",
                    self.active_drawer == Some(RightDrawer::HeadingOutline),
                    Message::ToggleDrawer(RightDrawer::HeadingOutline),
                    p,
                ),
            ]
            .spacing(6),
            hairline_h(p.border),
            text("Typography").size(11.0).color(rgba(p.muted_ink)),
            row![
                font_btn(ArticleFont::IaWriterQuattro, "Quattro"),
                font_btn(ArticleFont::IaWriterDuospace, "Duospace"),
                font_btn(ArticleFont::IaWriterMono, "Mono"),
                font_btn(ArticleFont::StixTwoText, "STIX Two"),
            ]
            .spacing(6),
            row![
                theme_swatch(PaperTheme::PaperLight, "Paper"),
                theme_swatch(PaperTheme::WarmSepia, "Sepia"),
                theme_swatch(PaperTheme::DarkInk, "Dark"),
            ]
            .spacing(6),
            row![
                row![
                    text("Size").size(11.5).color(rgba(p.muted_ink)),
                    space::horizontal(),
                    quiet_btn("−", false, Message::StepFontSize(-1.0), p),
                    text(format!("{:.0} pt", self.typo.font_size_px))
                        .size(12.0)
                        .color(rgba(p.ink)),
                    quiet_btn("+", false, Message::StepFontSize(1.0), p),
                ]
                .spacing(4)
                .width(Length::Fill)
                .align_y(Alignment::Center),
                space::horizontal().width(Length::Fixed(18.0)),
                row![
                    text("Width").size(11.5).color(rgba(p.muted_ink)),
                    space::horizontal(),
                    quiet_btn("−", false, Message::StepMeasure(-40.0), p),
                    text(format!("{:.0} px", self.typo.measure_px))
                        .size(12.0)
                        .color(rgba(p.ink)),
                    quiet_btn("+", false, Message::StepMeasure(40.0), p),
                ]
                .spacing(4)
                .width(Length::Fill)
                .align_y(Alignment::Center),
            ]
            .align_y(Alignment::Center),
            row![
                segment_btn(
                    "Justified",
                    self.typo.alignment == AlignmentMode::Justified,
                    Message::SetAlignment(AlignmentMode::Justified),
                    p,
                ),
                segment_btn(
                    "Ragged",
                    self.typo.alignment == AlignmentMode::RaggedRight,
                    Message::SetAlignment(AlignmentMode::RaggedRight),
                    p,
                ),
                segment_btn(
                    match self.raster_mode {
                        RasterMode::Grayscale => "Raster: Grayscale",
                        RasterMode::LcdSubpixel => "Raster: LCD RGB",
                    },
                    self.raster_mode == RasterMode::LcdSubpixel,
                    Message::ToggleRasterMode,
                    p,
                ),
            ]
            .spacing(6),
            hairline_h(p.border),
            text("Writing and citations").size(11.0).color(rgba(p.muted_ink)),
            row![
                segment_btn(
                    match self.focus_dimming {
                        FocusDimmingMode::Off => "Focus: Off",
                        FocusDimmingMode::Paragraph => "Focus: Paragraph",
                        FocusDimmingMode::Sentence => "Focus: Sentence",
                    },
                    self.focus_dimming != FocusDimmingMode::Off,
                    Message::CycleFocusDimming,
                    p,
                ),
                segment_btn(
                    "Typewriter",
                    self.typewriter_scroll,
                    Message::ToggleTypewriter,
                    p,
                ),
                segment_btn(
                    match self.keymap_mode {
                        KeymapMode::Emacs => "Keys: Emacs",
                        KeymapMode::Cua => "Keys: CUA",
                    },
                    self.keymap_mode == KeymapMode::Emacs,
                    Message::ToggleKeymap,
                    p,
                ),
            ]
            .spacing(6),
            row![
                pick_list(
                    styles,
                    Some(StyleChoice(self.citation_style)),
                    Message::SelectCitationStyle,
                )
                .width(Length::Fill)
                .text_size(12.0)
                .padding([6, 10])
                .style(move |_, status| pick_list_style(status, p))
                .menu_style(move |_| pick_list_menu_style(p)),
                pick_list(
                    placements,
                    Some(PlacementChoice(self.placement)),
                    Message::SelectPlacement,
                )
                .width(Length::Fill)
                .text_size(12.0)
                .padding([6, 10])
                .style(move |_, status| pick_list_style(status, p))
                .menu_style(move |_| pick_list_menu_style(p)),
            ]
            .spacing(8),
        ]
        .spacing(10);

        let card = container(panel_body)
            .width(Length::Fixed(520.0))
            .padding(20)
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

        // Quiet tab strip: active tab sits smoothly on the paper tone; inactive tabs stay borderless.
        let mut tab_row = row![].spacing(4).align_y(Alignment::Center);
        for (idx, entry) in tabs.iter().enumerate() {
            let is_active = idx == active_tab;
            let is_drop_hovered =
                self.hovered_drop == Some((pane_id, DropZone::TabSlot(idx)));
            let label = if entry.dirty {
                format!("{} ·", entry.title)
            } else {
                entry.title.clone()
            };

            let pill_content = row![
                text(label)
                    .size(12.0)
                    .color(rgba(if is_active { p.ink } else { p.muted_ink })),
                button(text("×").size(11.0).color(rgba(p.muted_ink)))
                    .padding([0, 3])
                    .style(move |_, status| menu_row_style(status, p))
                    .on_press(Message::CloseTab(pane_id, idx)),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            let pill = container(pill_content)
                .padding([5, 11])
                .style(move |_| {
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
                    .on_enter(Message::TabHoverDrop(Some((pane_id, DropZone::TabSlot(idx)))))
                    .on_exit(Message::TabHoverDrop(None))
                    .on_release(Message::TabDropOn(pane_id, DropZone::TabSlot(idx)))
            } else {
                mouse_area(pill).on_press(Message::TabDragStart(
                    pane_id,
                    idx,
                    entry.title.clone(),
                ))
            };
            tab_row = tab_row.push(area);
        }

        // Inline `+` button sits cleanly beside the tabs; trailing empty space accepts tab drops.
        tab_row = tab_row.push(quiet_btn("+", false, Message::NewTabInPane(pane_id), p));

        let tail_slot = DropZone::TabSlot(tabs.len());
        let tail_area: Element<'_, Message> = if is_dragging {
            mouse_area(space::horizontal())
                .on_enter(Message::TabHoverDrop(Some((pane_id, tail_slot))))
                .on_release(Message::TabDropOn(pane_id, tail_slot))
                .into()
        } else {
            space::horizontal().into()
        };
        tab_row = tab_row.push(tail_area);

        // Place the vector gear button at the far right of the top-right pane's tab bar.
        if self.is_top_right_pane(pane_id) {
            let gear_color = if self.settings_open {
                rgba(p.accent)
            } else {
                rgba(p.muted_ink)
            };
            let gear_icon = svg(svg::Handle::from_memory(GEAR_SVG))
                .width(Length::Fixed(16.0))
                .height(Length::Fixed(16.0))
                .style(move |_, _| svg::Style {
                    color: Some(gear_color),
                });
            let gear_btn = button(gear_icon)
                .padding([5, 7])
                .style(move |_, status| {
                    let bg = if self.settings_open {
                        Some(Background::Color(rgba(p.selection)))
                    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                        Some(Background::Color(rgba(p.code_bg)))
                    } else {
                        None
                    };
                    button::Style {
                        background: bg,
                        text_color: gear_color,
                        border: Border {
                            radius: 6.0.into(),
                            ..Border::default()
                        },
                        ..button::Style::default()
                    }
                })
                .on_press(Message::ToggleSettings);
            tab_row = tab_row.push(gear_btn);
        }

        let tab_bar = container(tab_row)
            .padding([5, 12])
            .width(Length::Fill)
            .style(move |_| flat_surface(p.chrome_bg));

        // Document canvas rendered via direct wgpu Primitive.
        let active_entry = tabs.get(active_tab);
        let canvas: Element<'_, Message> = if let Some(entry) = active_entry
            && let Some(tab_arc) = self.tab_models.get(&entry.tab_id)
        {
            let ac_open = self
                .autocomplete
                .as_ref()
                .is_some_and(|a| a.pane_id == pane_id);
            DocumentWidget {
                pane_id: pane_id.0,
                is_focused,
                accepts_keyboard: is_focused
                    && self.editor_has_focus
                    && !self.settings_open
                    && self.kill_ring_picker.is_none(),
                autocomplete_open: ac_open,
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

        // Anchor the floating `[@` citation autocomplete popup beside the caret in this pane.
        if let Some(ref ac) = self.autocomplete
            && ac.pane_id == pane_id
        {
            let popup = self.view_citation_autocomplete(ac);
            let px = ac.caret_rect.x.clamp(24.0, 680.0);
            let py = (ac.caret_rect.y + ac.caret_rect.height + 6.0).clamp(24.0, 560.0);
            layers = layers.push(pin(popup).x(px).y(py));
        }

        // Show translucent edge split drop zones over every pane while dragging a tab.
        if is_dragging {
            layers = layers.push(self.view_split_drop_overlay(pane_id));
        }

        column![tab_bar, hairline_h(p.border), layers]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_split_drop_overlay(&self, pane_id: PaneId) -> Element<'_, Message> {
        let p = self.theme.palette();
        let make_zone = |zone: DropZone, label: &'static str, w: Length, h: Length| {
            let hovered = self.hovered_drop == Some((pane_id, zone));
            let box_el = container(
                text(label)
                    .size(12.0)
                    .color(rgba(if hovered { p.paper } else { p.accent })),
            )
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
            make_zone(DropZone::Top, "Split Top", Length::Fill, Length::FillPortion(2)),
            row![
                make_zone(DropZone::Left, "Split Left", Length::FillPortion(2), Length::Fill),
                make_zone(DropZone::Center, "Move Tab Here", Length::FillPortion(6), Length::Fill),
                make_zone(DropZone::Right, "Split Right", Length::FillPortion(2), Length::Fill),
            ]
            .height(Length::FillPortion(6))
            .width(Length::Fill),
            make_zone(DropZone::Bottom, "Split Bottom", Length::Fill, Length::FillPortion(2)),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_citation_autocomplete<'a>(&'a self, ac: &'a AutocompleteState) -> Element<'a, Message> {
        let p = self.theme.palette();
        let mut list = column![
            row![
                text(format!("Cite bookmark: [@{}", ac.trigger.query))
                    .size(11.0)
                    .color(rgba(p.muted_ink)),
                space::horizontal(),
                text("Tab to insert").size(10.0).color(rgba(p.muted_ink)),
            ]
            .align_y(Alignment::Center),
            hairline_h(p.border),
        ]
        .spacing(4);

        if ac.hits.is_empty() {
            list = list.push(
                text("No matching bookmarks")
                    .size(12.0)
                    .color(rgba(p.muted_ink)),
            );
        } else {
            for (idx, hit) in ac.hits.iter().enumerate() {
                let selected = idx == ac.selected;
                let mut item_col = column![
                    text(&hit.title).size(13.0).color(rgba(p.ink)),
                    text(format!("@{} · {}", hit.cite_key, truncate(&hit.url, 56)))
                        .size(11.0)
                        .color(rgba(p.muted_ink)),
                ]
                .spacing(2);

                if !hit.used_in_docs.is_empty() {
                    item_col = item_col.push(
                        text(format!("Cited in: {}", hit.used_in_docs.join(", ")))
                            .size(10.0)
                            .color(rgba(p.accent)),
                    );
                }

                let btn = button(item_col)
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
                    .on_press(Message::AcceptAutocompleteIndex(idx));
                list = list.push(btn);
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

    fn view_drawer(&self, drawer: RightDrawer) -> Element<'_, Message> {
        let p = self.theme.palette();
        let tabs = row![
            segment_btn(
                "Citations",
                drawer == RightDrawer::DocumentCitations,
                Message::ToggleDrawer(RightDrawer::DocumentCitations),
                p,
            ),
            segment_btn(
                "Bookmarks",
                drawer == RightDrawer::AllBookmarks,
                Message::ToggleDrawer(RightDrawer::AllBookmarks),
                p,
            ),
            segment_btn(
                "Outline",
                drawer == RightDrawer::HeadingOutline,
                Message::ToggleDrawer(RightDrawer::HeadingOutline),
                p,
            ),
            quiet_btn("×", false, Message::ToggleDrawer(drawer), p),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match drawer {
            RightDrawer::DocumentCitations => self.view_document_citations_drawer(),
            RightDrawer::AllBookmarks => self.view_all_bookmarks_drawer(),
            RightDrawer::HeadingOutline => self.view_outline_drawer(),
        };

        column![
            container(tabs).padding([10, 12]),
            hairline_h(p.border),
            container(body)
                .padding([12, 14])
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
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

        let mut col = column![
            pick_list(
                styles,
                Some(StyleChoice(self.citation_style)),
                Message::SelectCitationStyle,
            )
            .width(Length::Fill)
            .text_size(12.0)
            .padding([6, 10])
            .style(move |_, status| pick_list_style(status, p))
            .menu_style(move |_| pick_list_menu_style(p)),
            pick_list(
                placements,
                Some(PlacementChoice(self.placement)),
                Message::SelectPlacement,
            )
            .width(Length::Fill)
            .text_size(12.0)
            .padding([6, 10])
            .style(move |_, status| pick_list_style(status, p))
            .menu_style(move |_| pick_list_menu_style(p)),
            hairline_h(p.border),
        ]
        .spacing(8);

        if let Some(ref ed) = self.editing_citation {
            let editor = container(
                column![
                    text(format!("Edit @{}", ed.cite_key))
                        .size(12.5)
                        .color(rgba(p.accent)),
                    text_input("Title", &ed.title)
                        .on_input(Message::EditorTitleChanged)
                        .size(12.0)
                        .padding(6),
                    text_input("Authors (Last, First; ...)", &ed.authors)
                        .on_input(Message::EditorAuthorsChanged)
                        .size(12.0)
                        .padding(6),
                    text_input("Date (YYYY-MM-DD)", &ed.date)
                        .on_input(Message::EditorDateChanged)
                        .size(12.0)
                        .padding(6),
                    text_input("Publisher / Journal", &ed.publisher)
                        .on_input(Message::EditorPublisherChanged)
                        .size(12.0)
                        .padding(6),
                    text_input("DOI", &ed.doi)
                        .on_input(Message::EditorDoiChanged)
                        .size(12.0)
                        .padding(6),
                    row![
                        segment_btn("Save", true, Message::SaveCitationEditor, p),
                        segment_btn("Cancel", false, Message::CloseCitationEditor, p),
                    ]
                    .spacing(6),
                ]
                .spacing(6),
            )
            .padding(10)
            .style(move |_| flat_surface(p.paper));
            col = col.push(editor);
            col = col.push(hairline_h(p.border));
        }

        if doc.citations.is_empty() {
            col = col.push(
                text("No citations in this document yet. Type [@ anywhere in the editor to search and insert from your bookmarks.")
                    .size(12.0)
                    .color(rgba(p.muted_ink)),
            );
        } else {
            let mut entries_col = column![].spacing(4);
            for (idx, entry) in doc.formatted.entries.iter().enumerate() {
                let first_byte = doc
                    .citations
                    .iter()
                    .find(|o| o.items.iter().any(|t| t.key == entry.cite_key))
                    .map_or(0, |o| o.byte_range.start);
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
                        quiet_btn("Jump", false, Message::JumpToByte(first_byte), p),
                        quiet_btn("Enrich", false, Message::TriggerEnrich(entry.cite_key.clone()), p),
                        quiet_btn("Edit", false, Message::OpenCitationEditor(entry.cite_key.clone()), p),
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

        let filtered: Vec<(String, String, String, String, Vec<String>)> =
            if self.bookmarks_query.trim().is_empty() {
                let start = self.bookmarks_page * BOOKMARKS_PAGE_SIZE;
                snap.entries()
                    .iter()
                    .skip(start)
                    .take(BOOKMARKS_PAGE_SIZE)
                    .map(|e| {
                        (
                            e.cite_key.clone(),
                            e.title.clone(),
                            e.url.clone(),
                            e.folder.clone(),
                            e.used_in_docs.clone(),
                        )
                    })
                    .collect()
            } else {
                let hits = snap.search(
                    &self.bookmarks_query,
                    (self.bookmarks_page + 1) * BOOKMARKS_PAGE_SIZE,
                );
                let start = self.bookmarks_page * BOOKMARKS_PAGE_SIZE;
                hits.into_iter()
                    .skip(start)
                    .take(BOOKMARKS_PAGE_SIZE)
                    .map(|h| (h.cite_key, h.title, h.url, h.folder, h.used_in_docs))
                    .collect()
            };

        let count = filtered.len();
        let mut list = column![].spacing(2);
        for (idx, (cite_key, title, url, folder, used_in)) in filtered.into_iter().enumerate() {
            let mut row_col = column![
                text(title).size(12.5).color(rgba(p.ink)),
                text(truncate(&url, 44)).size(10.5).color(rgba(p.muted_ink)),
            ]
            .spacing(3);

            if !folder.is_empty() {
                row_col = row_col.push(
                    text(folder)
                        .size(10.0)
                        .color(rgba(p.muted_ink)),
                );
            }

            if !used_in.is_empty() {
                let mut tags_row = row![].spacing(4);
                for doc_tag in used_in.iter().take(3) {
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
                    quiet_btn("Cite", false, Message::CiteBookmarkKey(cite_key.clone()), p),
                    quiet_btn("Enrich", false, Message::TriggerEnrich(cite_key.clone()), p),
                    quiet_btn("Edit", false, Message::OpenCitationEditor(cite_key), p),
                ]
                .spacing(4),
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

        let pager = row![
            text(format!(
                "{} synced · page {}",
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
            text_input("Search bookmarks by title or URL...", &self.bookmarks_query)
                .id(Id::new("bookmarks-search"))
                .on_input(Message::BookmarksQueryChanged)
                .size(12.5)
                .padding([7, 10])
                .style(move |_, status| text_input_style(status, p)),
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
            return text("No headings in this document.")
                .size(12.0)
                .color(rgba(p.muted_ink))
                .into();
        }
        let mut list = column![].spacing(2);
        for h in doc.headings.iter().take(200) {
            let indent = (h.level.saturating_sub(1) as f32) * 14.0;
            let btn = button(text(&h.title).size(12.5).color(rgba(p.ink)))
                .width(Length::Fill)
                .padding(Padding {
                    top: 6.0,
                    right: 8.0,
                    bottom: 6.0,
                    left: 8.0 + indent,
                })
                .style(move |_, status| menu_row_style(status, p))
                .on_press(Message::JumpToByte(h.byte_offset));
            list = list.push(btn);
        }
        scrollable(list).height(Length::Fill).into()
    }

    fn view_kill_ring_picker<'a>(&'a self, picker: &'a KillRingPickerState) -> Element<'a, Message> {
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

    fn is_top_right_pane(&self, pane_id: PaneId) -> bool {
        fn top_right_leaf(node: &PaneNode) -> PaneId {
            match node {
                PaneNode::Leaf { pane_id, .. } => *pane_id,
                PaneNode::Split {
                    axis,
                    first,
                    second,
                    ..
                } => match axis {
                    SplitAxis::Vertical => top_right_leaf(second),
                    SplitAxis::Horizontal => top_right_leaf(first),
                },
            }
        }
        top_right_leaf(&self.workspace.root) == pane_id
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
            (format!("Drop '{}' on a tab bar or pane edge", drag.title), true)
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
            hud = hud.push(
                text(transient)
                    .size(11.5)
                    .color(rgba(if is_accent { p.accent } else { p.muted_ink })),
            );
        }

        container(hud)
            .padding([5, 16])
            .width(Length::Fill)
            .style(move |_| flat_surface(p.chrome_bg))
            .into()
    }
}

fn count_paragraphs(doc: &DocumentBuffer) -> usize {
    (0..doc.block_count())
        .filter(|&i| !doc.slice_block(i).trim().is_empty())
        .count()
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
        button::Status::Hovered | button::Status::Pressed => Some(Background::Color(rgba(p.code_bg))),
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
            color: if active { rgba(p.accent) } else { Color::TRANSPARENT },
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

fn segment_btn_owned<'a>(
    label: String,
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

fn pick_list_style(
    status: pick_list::Status,
    p: crate::theme::ThemePalette,
) -> pick_list::Style {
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
         Folio is a native Markdown writer designed for long-form essays and academic manuscripts. \
         Place the cursor inside any **bold**, *italic*, or `code` span to expand its raw Markdown \
         syntax in place, and move outside to read clean typeset prose.\n\n\
         ## Print Typography and Mathematics\n\n\
         Every paragraph is shaped with OpenType ligatures, Liang dictionary hyphenation, optical \
         hanging punctuation, and Knuth-Plass optimal line breaking in **iA Writer Quattro**, \
         **iA Writer Duospace**, **iA Writer Mono**, or **STIX Two Text**.\n\n\
         Inline math such as $E = mc^2$ renders directly through the GPU glyph atlas using STIX Two Math, \
         and display equations stand centered on the page:\n\n\
         $$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$\n\n\
         ## Emacs Editing and Citations\n\n\
         - Move with `C-f`, `C-b`, `C-n`, `C-p`, `C-a`, `C-e`, `M-f`, and `M-b`.\n\n\
         - Kill and yank with `C-k`, `C-w`, `M-w`, `C-y`, `M-y`, and search the kill ring with `C-c y`.\n\n\
         - Undo losslessly with `C-/` and break the undo chain with `C-g` to reverse direction.\n\n\
         - Split panes with `C-x 2`, `C-x 3`, `C-x o`, `C-x 0`, `C-x 1`, or drag any tab onto a pane edge.\n\n\
         - Type `[@` anywhere to search your synced browser bookmarks and press `Tab` to insert an MLA or Chicago citation.\n\n\
         | Shortcut | Action |\n\
         | --- | --- |\n\
         | `C-c c` | Toggle Document Citations drawer |\n\
         | `C-c b` | Toggle All Bookmarks drawer |\n\
         | `C-c o` | Toggle Heading Outline drawer |\n\
         | `C-c y` | Open Fuzzy Kill Ring picker |\n",
    )
}
