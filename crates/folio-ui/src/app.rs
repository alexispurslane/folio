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
    button, column, container, mouse_area, pick_list, pin, row, rule, scrollable, space, stack,
    text, text_input,
};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Font, Length, Padding, Shadow,
    Subscription, Task, Theme, Vector, event, mouse, time,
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
    ToggleAlignment,
    ToggleRasterMode,
    CycleFocusDimming,
    ToggleTypewriter,
    ToggleKeymap,
    ToggleChrome,
    StepFontSize(f32),
    StepMeasure(f32),

    // Drawers
    ToggleDrawer(RightDrawer),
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
    pub show_toolbar: bool,

    active_drawer: Option<RightDrawer>,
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
            show_toolbar: true,
            active_drawer: None,
            dragging_tab: None,
            hovered_drop: None,
            autocomplete: None,
            kill_ring_picker: None,
            editing_citation: None,
            bookmarks_query: String::new(),
            bookmarks_page: 0,
            active_prefix: None,
            active_isearch: None,
            status_toast: "Emacs keybindings active · Type [@ to cite Firefox bookmarks".into(),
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
            let mark = if doc.dirty { "*" } else { "" };
            format!("{}{mark} — Folio", doc.title)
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
                self.save_active_document();
                Task::none()
            }

            Message::ExportBibtex => {
                self.export_active(ExportFormat {
                    label: "BibTeX",
                    ext: "bib",
                });
                Task::none()
            }
            Message::ExportCslJson => {
                self.export_active(ExportFormat {
                    label: "CSL-JSON",
                    ext: "json",
                });
                Task::none()
            }
            Message::ExportHayagrivaYaml => {
                self.export_active(ExportFormat {
                    label: "Hayagriva YAML",
                    ext: "yaml",
                });
                Task::none()
            }
            Message::ExportHtml => {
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

            Message::ToggleChrome => {
                self.show_toolbar = !self.show_toolbar;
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
                Task::none()
            }

            Message::JumpToByte(byte_offset) => {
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
                Task::none()
            }
        }
    }

    fn handle_document_signal(&mut self, sig: DocumentSignal) -> Task<Message> {
        match sig {
            DocumentSignal::Focused { pane_id } => {
                self.workspace.focused_pane = PaneId(pane_id);
                self.sync_active_inline_labels();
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
                    let hits = self.search_index.load().search(&trig.query, 10);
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
                if let Some(open) = self.documents.get_mut(&id) {
                    open.word_count = word_count;
                    open.dirty = true;
                }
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
                        self.kill_ring_picker = Some(KillRingPickerState {
                            pane_id: pid,
                            query: String::new(),
                        });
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
        if let Some(open) = self.documents.get_mut(&doc_id) {
            open.dirty = true;
            if let Ok(buf) = open.doc.lock() {
                open.word_count = buf.total_words();
            }
        }
        self.workspace.update_doc_meta(doc_id, None, true);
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

        let mut root_col = column![];

        if self.show_toolbar {
            root_col = root_col.push(self.view_toolbar());
            root_col = root_col.push(rule::horizontal(1));
        }

        let workspace_view = self.view_pane_node(&self.workspace.root);

        let body: Element<'_, Message> = if let Some(drawer) = self.active_drawer {
            row![
                container(workspace_view)
                    .width(Length::Fill)
                    .height(Length::Fill),
                rule::vertical(1),
                container(self.view_drawer(drawer))
                    .width(Length::Fixed(360.0))
                    .height(Length::Fill)
                    .style(move |_| panel_style(palette.chrome_bg, palette.border)),
            ]
            .height(Length::Fill)
            .into()
        } else {
            container(workspace_view)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

        root_col = root_col.push(body);
        root_col = root_col.push(rule::horizontal(1));
        root_col = root_col.push(self.view_status_hud());

        let base: Element<'_, Message> = container(root_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        // Layer floating overlays (Kill Ring Fuzzy Picker) cleanly above the entire workspace.
        if let Some(ref picker) = self.kill_ring_picker {
            stack![base, self.view_kill_ring_picker(picker)].into()
        } else {
            base
        }
    }

    fn view_toolbar(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let fonts = ArticleFont::all().map(FontChoice);
        let themes = PaperTheme::all().map(ThemeChoice);
        let styles = CitationStyle::all().map(StyleChoice);
        let placements = [
            PlacementChoice(BibliographyPlacement::Bibliography),
            PlacementChoice(BibliographyPlacement::Footnote),
        ];

        let align_label = match self.typo.alignment {
            AlignmentMode::Justified => "Justified",
            AlignmentMode::RaggedRight => "Ragged",
        };
        let raster_label = match self.raster_mode {
            RasterMode::Grayscale => "Grayscale",
            RasterMode::LcdSubpixel => "LCD RGB",
        };
        let focus_label = match self.focus_dimming {
            FocusDimmingMode::Off => "Focus: Off",
            FocusDimmingMode::Paragraph => "Focus: Para",
            FocusDimmingMode::Sentence => "Focus: Sent",
        };
        let keymap_label = match self.keymap_mode {
            KeymapMode::Emacs => "Emacs",
            KeymapMode::Cua => "CUA",
        };

        let bar = row![
            tool_btn("Open", Message::OpenFileDialog, p),
            tool_btn("Save", Message::SaveActiveDocument, p),
            pick_list(fonts, Some(FontChoice(self.typo.article_font)), Message::SelectArticleFont)
                .text_size(12.0)
                .padding([4, 8]),
            pick_list(themes, Some(ThemeChoice(self.theme)), Message::SelectTheme)
                .text_size(12.0)
                .padding([4, 8]),
            pick_list(styles, Some(StyleChoice(self.citation_style)), Message::SelectCitationStyle)
                .text_size(12.0)
                .padding([4, 8]),
            pick_list(placements, Some(PlacementChoice(self.placement)), Message::SelectPlacement)
                .text_size(12.0)
                .padding([4, 8]),
            tool_btn(align_label, Message::ToggleAlignment, p),
            tool_btn(raster_label, Message::ToggleRasterMode, p),
            tool_btn(focus_label, Message::CycleFocusDimming, p),
            tool_btn(
                if self.typewriter_scroll {
                    "Typewriter: On"
                } else {
                    "Typewriter"
                },
                Message::ToggleTypewriter,
                p,
            ),
            tool_btn(keymap_label, Message::ToggleKeymap, p),
            tool_btn("A-", Message::StepFontSize(-1.0), p),
            tool_btn("A+", Message::StepFontSize(1.0), p),
            space::horizontal(),
            tool_btn("BibTeX", Message::ExportBibtex, p),
            tool_btn("HTML", Message::ExportHtml, p),
            tool_btn("Zen", Message::ToggleChrome, p),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        container(bar)
            .padding([6, 10])
            .width(Length::Fill)
            .style(move |_| panel_style(p.chrome_bg, p.border))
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

        // Top tab bar with draggable tab pills + drop slot indicators.
        let mut tab_row = row![].spacing(4).align_y(Alignment::Center);
        for (idx, entry) in tabs.iter().enumerate() {
            let is_active = idx == active_tab;
            let is_drop_hovered =
                self.hovered_drop == Some((pane_id, DropZone::TabSlot(idx)));
            let label = if entry.dirty {
                format!("{} *", entry.title)
            } else {
                entry.title.clone()
            };

            let pill_content = row![
                text(label).size(12.0),
                button(text("×").size(11.0))
                    .padding([0, 4])
                    .style(move |_, _| ghost_button_style(p.muted_ink))
                    .on_press(Message::CloseTab(pane_id, idx)),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            let pill = container(pill_content)
                .padding([5, 10])
                .style(move |_| {
                    let bg = if is_drop_hovered {
                        rgba(p.selection)
                    } else if is_active {
                        rgba(p.paper)
                    } else {
                        rgba(p.chrome_bg)
                    };
                    let border_col = if is_drop_hovered || (is_active && is_focused) {
                        rgba(p.accent)
                    } else {
                        rgba(p.border)
                    };
                    container::Style {
                        background: Some(Background::Color(bg)),
                        border: Border {
                            color: border_col,
                            width: if is_drop_hovered { 2.0 } else { 1.0 },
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

        // Trailing empty space in the tab bar accepts tab drops cleanly + `+` new tab button.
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
        tab_row = tab_row.push(tool_btn("+", Message::NewTabInPane(pane_id), p));

        let tab_bar = container(tab_row)
            .padding([4, 8])
            .width(Length::Fill)
            .style(move |_| panel_style(p.chrome_bg, p.border));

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

        column![tab_bar, rule::horizontal(1), layers]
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
                text(format!("Cite Firefox bookmark: [@{}", ac.trigger.query))
                    .size(11.0)
                    .color(rgba(p.muted_ink)),
                space::horizontal(),
                text("Tab to insert").size(10.0).color(rgba(p.muted_ink)),
            ]
            .align_y(Alignment::Center),
            rule::horizontal(1),
        ]
        .spacing(4);

        if ac.hits.is_empty() {
            list = list.push(
                text("No matching Firefox bookmarks")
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
            drawer_tab_btn(
                "Doc Citations",
                drawer == RightDrawer::DocumentCitations,
                Message::ToggleDrawer(RightDrawer::DocumentCitations),
                p,
            ),
            drawer_tab_btn(
                "All Bookmarks",
                drawer == RightDrawer::AllBookmarks,
                Message::ToggleDrawer(RightDrawer::AllBookmarks),
                p,
            ),
            drawer_tab_btn(
                "Outline",
                drawer == RightDrawer::HeadingOutline,
                Message::ToggleDrawer(RightDrawer::HeadingOutline),
                p,
            ),
        ]
        .spacing(4);

        let body: Element<'_, Message> = match drawer {
            RightDrawer::DocumentCitations => self.view_document_citations_drawer(),
            RightDrawer::AllBookmarks => self.view_all_bookmarks_drawer(),
            RightDrawer::HeadingOutline => self.view_outline_drawer(),
        };

        column![
            container(tabs).padding(8),
            rule::horizontal(1),
            container(body)
                .padding(10)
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

        let mut col = column![
            text(format!(
                "{} · {}",
                self.citation_style.display_name(),
                self.placement.display_name()
            ))
            .size(11.0)
            .color(rgba(p.muted_ink)),
            row![
                tool_btn("BibTeX", Message::ExportBibtex, p),
                tool_btn("CSL-JSON", Message::ExportCslJson, p),
                tool_btn("YAML", Message::ExportHayagrivaYaml, p),
                tool_btn("HTML", Message::ExportHtml, p),
            ]
            .spacing(4),
            rule::horizontal(1),
        ]
        .spacing(8);

        // Inline metadata editor when editing a citation.
        if let Some(ref ed) = self.editing_citation {
            let editor = container(
                column![
                    text(format!("Edit @{}", ed.cite_key))
                        .size(13.0)
                        .color(rgba(p.accent)),
                    text_input("Title", &ed.title)
                        .on_input(Message::EditorTitleChanged)
                        .size(12.0),
                    text_input("Authors (Last, First; ...)", &ed.authors)
                        .on_input(Message::EditorAuthorsChanged)
                        .size(12.0),
                    text_input("Date (YYYY-MM-DD)", &ed.date)
                        .on_input(Message::EditorDateChanged)
                        .size(12.0),
                    text_input("Publisher / Journal", &ed.publisher)
                        .on_input(Message::EditorPublisherChanged)
                        .size(12.0),
                    text_input("DOI", &ed.doi)
                        .on_input(Message::EditorDoiChanged)
                        .size(12.0),
                    row![
                        tool_btn("Save", Message::SaveCitationEditor, p),
                        tool_btn("Cancel", Message::CloseCitationEditor, p),
                    ]
                    .spacing(6),
                ]
                .spacing(6),
            )
            .padding(8)
            .style(move |_| panel_style(p.paper, p.accent));
            col = col.push(editor);
        }

        if doc.citations.is_empty() {
            col = col.push(
                text("No citations in this document yet. Type [@ in the editor to insert from Firefox bookmarks.")
                    .size(12.0)
                    .color(rgba(p.muted_ink)),
            );
        } else {
            let mut entries_col = column![].spacing(8);
            for entry in &doc.formatted.entries {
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

                let card = container(
                    column![
                        row![
                            text(format!("[{}] @{}", entry.number, entry.cite_key))
                                .size(12.0)
                                .color(rgba(p.accent)),
                            space::horizontal(),
                            text(format!("{occ_count}×")).size(11.0).color(rgba(p.muted_ink)),
                        ],
                        text(&entry.formatted_text).size(12.0).color(rgba(p.ink)),
                        row![
                            tool_btn("Jump", Message::JumpToByte(first_byte), p),
                            tool_btn("Enrich", Message::TriggerEnrich(entry.cite_key.clone()), p),
                            tool_btn(
                                "Edit",
                                Message::OpenCitationEditor(entry.cite_key.clone()),
                                p,
                            ),
                        ]
                        .spacing(6),
                    ]
                    .spacing(4),
                )
                .padding(8)
                .width(Length::Fill)
                .style(move |_| panel_style(p.paper, p.border));
                entries_col = entries_col.push(card);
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

        let mut list = column![].spacing(6);
        for (cite_key, title, url, folder, used_in) in filtered {
            let mut card_col = column![
                text(title).size(12.5).color(rgba(p.ink)),
                text(truncate(&url, 46)).size(10.5).color(rgba(p.muted_ink)),
            ]
            .spacing(2);

            if !folder.is_empty() {
                card_col = card_col.push(text(format!("Folder: {folder}")).size(10.0).color(rgba(p.muted_ink)));
            }

            if !used_in.is_empty() {
                let mut tags_row = row![].spacing(4);
                for doc_tag in used_in.iter().take(4) {
                    let pill = container(text(doc_tag.clone()).size(10.0).color(rgba(p.accent)))
                        .padding([2, 6])
                        .style(move |_| panel_style(p.selection, p.accent));
                    tags_row = tags_row.push(pill);
                }
                card_col = card_col.push(tags_row);
            }

            card_col = card_col.push(
                row![
                    tool_btn("Cite", Message::CiteBookmarkKey(cite_key.clone()), p),
                    tool_btn("Enrich", Message::TriggerEnrich(cite_key.clone()), p),
                    tool_btn("Edit", Message::OpenCitationEditor(cite_key), p),
                ]
                .spacing(6),
            );

            list = list.push(
                container(card_col)
                    .padding(7)
                    .width(Length::Fill)
                    .style(move |_| panel_style(p.paper, p.border)),
            );
        }

        let pager = row![
            tool_btn("Prev", Message::BookmarksPageStep(-1), p),
            text(format!(
                "Page {} ({} synced)",
                self.bookmarks_page + 1,
                total_synced
            ))
            .size(11.0)
            .color(rgba(p.muted_ink)),
            space::horizontal(),
            tool_btn("Next", Message::BookmarksPageStep(1), p),
        ]
        .align_y(Alignment::Center)
        .spacing(6);

        column![
            text_input("Fuzzy filter Firefox bookmarks...", &self.bookmarks_query)
                .on_input(Message::BookmarksQueryChanged)
                .size(12.5)
                .padding(6),
            pager,
            rule::horizontal(1),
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
        let mut list = column![].spacing(4);
        for h in doc.headings.iter().take(200) {
            let indent = (h.level.saturating_sub(1) as f32) * 12.0;
            let btn = button(text(&h.title).size(12.5).color(rgba(p.ink)))
                .width(Length::Fill)
                .padding(Padding {
                    top: 4.0,
                    right: 6.0,
                    bottom: 4.0,
                    left: 6.0 + indent,
                })
                .style(move |_, _| ghost_button_style(p.ink))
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
            .on_input(Message::KillRingQueryChanged)
            .size(13.0)
            .padding(8);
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
                    tool_btn("Close", Message::CloseKillRingPicker, p),
                ]
                .align_y(Alignment::Center),
                input,
                rule::horizontal(1),
                scrollable(list).height(Length::Fixed(280.0)),
            ]
            .spacing(8),
        )
        .width(Length::Fixed(540.0))
        .padding(12)
        .style(move |_| container::Style {
            background: Some(Background::Color(rgba(p.paper))),
            border: Border {
                color: rgba(p.accent),
                width: 1.5,
                radius: 8.0.into(),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.28),
                offset: Vector::new(0.0, 8.0),
                blur_radius: 24.0,
            },
            ..container::Style::default()
        });

        container(modal)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))),
                ..container::Style::default()
            })
            .into()
    }

    fn view_status_hud(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let words = self.active_document().map_or(0, |d| d.word_count);
        let read_mins = (words / 230).max(usize::from(words > 0));
        let bookmarks_count = self.search_index.load().len();

        let mode_hint = if let Some(ref q) = self.active_isearch {
            format!("I-search: {q}")
        } else if let Some(prefix) = self.active_prefix {
            match prefix {
                KeyPrefix::CtrlX => "C-x-".into(),
                KeyPrefix::CtrlC => "C-c-".into(),
            }
        } else if let Some(ref drag) = self.dragging_tab {
            format!("Dragging tab '{}' — drop on a tab bar or pane edge", drag.title)
        } else {
            self.status_toast.clone()
        };

        let hud = row![
            text(format!("{words} words · ~{read_mins} min read"))
                .size(11.5)
                .color(rgba(p.muted_ink)),
            text("·").size(11.5).color(rgba(p.muted_ink)),
            text(mode_hint).size(11.5).color(rgba(p.ink)),
            space::horizontal(),
            text(format!("Firefox: {bookmarks_count}"))
                .size(11.5)
                .color(rgba(p.muted_ink)),
            tool_btn(
                "Doc Citations",
                Message::ToggleDrawer(RightDrawer::DocumentCitations),
                p,
            ),
            tool_btn(
                "All Bookmarks",
                Message::ToggleDrawer(RightDrawer::AllBookmarks),
                p,
            ),
            tool_btn(
                "Outline",
                Message::ToggleDrawer(RightDrawer::HeadingOutline),
                p,
            ),
            if !self.show_toolbar {
                tool_btn("Toolbar", Message::ToggleChrome, p)
            } else {
                space::horizontal().width(Length::Fixed(0.0)).into()
            },
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        container(hud)
            .padding([4, 10])
            .width(Length::Fill)
            .style(move |_| panel_style(p.chrome_bg, p.border))
            .into()
    }
}

fn rgba(c: [f32; 4]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], c[3])
}

fn panel_style(bg: [f32; 4], border: [f32; 4]) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(bg))),
        border: Border {
            color: rgba(border),
            width: 1.0,
            radius: 4.0.into(),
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

fn tool_btn<'a>(
    label: &'a str,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(text(label).size(11.5).color(rgba(p.ink)))
        .padding([4, 8])
        .style(move |_, status| {
            let bg = match status {
                button::Status::Hovered | button::Status::Pressed => rgba(p.selection),
                _ => rgba(p.paper),
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: rgba(p.ink),
                border: Border {
                    color: rgba(p.border),
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..button::Style::default()
            }
        })
        .on_press(msg)
        .into()
}

fn drawer_tab_btn<'a>(
    label: &'a str,
    active: bool,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label)
            .size(11.5)
            .color(rgba(if active { p.accent } else { p.muted_ink })),
    )
    .padding([5, 8])
    .style(move |_, _| button::Style {
        background: Some(Background::Color(if active {
            rgba(p.paper)
        } else {
            Color::TRANSPARENT
        })),
        text_color: rgba(if active { p.accent } else { p.muted_ink }),
        border: Border {
            color: if active { rgba(p.accent) } else { rgba(p.border) },
            width: 1.0,
            radius: 4.0.into(),
        },
        ..button::Style::default()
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
         - Move with `C-f`, `C-b`, `C-n`, `C-p`, `C-a`, `C-e`, `M-f`, and `M-b`.\n\
         - Kill and yank with `C-k`, `C-w`, `M-w`, `C-y`, `M-y`, and fuzzy kill-ring search via `C-c y`.\n\
         - Undo losslessly with `C-/` and break the undo chain with `C-g` to reverse direction.\n\
         - Split panes with `C-x 2`, `C-x 3`, `C-x o`, `C-x 0`, `C-x 1`, or drag any tab onto a pane edge.\n\
         - Type `[@` anywhere to fuzzy-search your synced Firefox bookmarks and press `Tab` to insert an MLA or Chicago citation.\n\n\
         | Shortcut | Action |\n\
         | --- | --- |\n\
         | `C-c c` | Toggle Document Citations drawer |\n\
         | `C-c b` | Toggle All Bookmarks drawer |\n\
         | `C-c o` | Toggle Heading Outline drawer |\n\
         | `C-c y` | Open Fuzzy Kill Ring picker |\n",
    )
}
