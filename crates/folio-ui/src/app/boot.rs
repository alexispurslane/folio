//! Application entry point, dependency-injected boot, render service assembly, and Iced
//! subscriptions for `FolioApp`.

use super::app_state::{ChromeState, DocMapState, InputState, MediaState, SpellingUiState, TestHooks};
use super::citations_ops::{StoreWriteOp, StoreWriter};
use super::overlay_state::{ActiveDrag, ActiveOverlay};
use super::{
    AppUpdateUiState, AtprotoUiState, CitationsUiState, CloudSyncState, FolioApp,
    FolioBootConfig, HoverState, Message, OpenDocument, PublishRuntimeState, RightDrawer,
    SearchPanelState, SubstackUiState, UpdateAction, VideoPlayerAction, WorkerEvent, autosave_ops,
    citations_ops, entities_inspector, integrations_ops, motion_ops, session_timer, update_ops,
    worker_events,
};
use crate::doc_widget::{LiveTabModel, SharedRenderServices};
use crate::render_list::{SearchHighlightOverlay, UiBlockCache};
use crate::search_worker::{SearchWorker, SharedSearchCache};
use crate::settings::{AppSettings, default_settings_path};
use crate::wgpu_doc::SharedGlyphAtlas;
use crate::workspace::{DocId, TabId, WorkspaceLayout};
use arc_swap::ArcSwap;
use folio_cite::{
    CitationDocConfig, CitationSearchIndex, CitationWorker, CitationWorkerHooks, LibraryFilter,
    SharedCitationCache,
};
use folio_core::{DocIndexSubscriber, DocumentIndexHub};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{
    FontLibrary, HeightConvergenceWorker, MathLayoutEngine, ParagraphLayoutEngine,
    TypographyConfig, clamped_frame_typography,
};
use iced::{Color, Event, Font, Subscription, Task, Theme, event, mouse, time, window};
use crate::platform::Duration;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::mpsc::UnboundedSender;

/// Parsed command-line action for the `folio` desktop binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    Run(Vec<PathBuf>),
    PrintHelp,
    PrintVersion,
}

/// Formats the CLI usage banner shared by `--help` and invalid-flag error output.
#[must_use]
pub fn cli_usage() -> String {
    format!(
        "folio {} - native WYSIWYG Markdown focus writer\n\nUsage: folio [OPTIONS] [--] [FILES...]\n\nOptions:\n  -h, --help     Show this help message\n  -V, --version  Show version information",
        env!("CARGO_PKG_VERSION")
    )
}

/// Parses raw CLI arguments (excluding `argv[0]`), stopping flag interpretation at `--` and
/// rejecting unknown `-*` flags before `--` with a usage error message.
pub fn parse_cli_args<I, S>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut paths = Vec::new();
    let mut positional_only = false;
    for raw in args {
        let arg = raw.as_ref();
        if !positional_only {
            match arg {
                "--" => {
                    positional_only = true;
                    continue;
                }
                "-V" | "--version" => return Ok(CliAction::PrintVersion),
                "-h" | "--help" => return Ok(CliAction::PrintHelp),
                flag if flag.starts_with('-') && flag.len() > 1 => {
                    return Err(format!("folio: unknown option '{flag}'\n\n{}", cli_usage()));
                }
                _ => {}
            }
        }
        paths.push(PathBuf::from(arg));
    }
    Ok(CliAction::Run(paths))
}

/// Launches the Folio native desktop application with explicit initial file paths.
pub fn run_with_paths(cli_paths: Vec<PathBuf>) -> iced::Result {
    let (fonts, needs_bg_linux_fonts) = FontLibrary::load_default_for_app();
    let spell_dict =
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty));
    launch_iced_app(fonts, spell_dict, cli_paths, needs_bg_linux_fonts, (1380.0, 900.0))
}

/// Launches Folio on `wasm32` using pre-loaded font blobs, spell dictionary, and browser viewport size.
#[cfg(target_arch = "wasm32")]
pub fn run_web_app(
    fonts: FontLibrary,
    spell_dict: Arc<SpellDictionary>,
    initial_size: (f32, f32),
) -> iced::Result {
    launch_iced_app(fonts, spell_dict, Vec::new(), false, initial_size)
}

/// Launches Folio on native mobile (Android / iOS) using pre-loaded bundled fonts and dictionary.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn run_mobile_app(
    fonts: FontLibrary,
    spell_dict: Arc<SpellDictionary>,
    initial_size: (f32, f32),
) -> iced::Result {
    launch_iced_app(fonts, spell_dict, Vec::new(), false, initial_size)
}

fn launch_iced_app(
    fonts: FontLibrary,
    spell_dict: Arc<SpellDictionary>,
    cli_paths: Vec<PathBuf>,
    needs_bg_linux_fonts: bool,
    initial_size: (f32, f32),
) -> iced::Result {
    let ui_font_faces = fonts.ui_font_faces();
    let code_font_faces = fonts.code_font_faces();
    let ui_family_static: &'static str = Box::leak(fonts.ui_family.clone().into_boxed_str());
    let code_family_static: &'static str = Box::leak(fonts.code_family.clone().into_boxed_str());

    if !ui_font_faces.is_empty() {
        crate::kit::register_ui_font(ui_family_static);
    }
    if !code_font_faces.is_empty() {
        crate::kit::register_code_font(code_family_static);
    }

    let mut app = iced::application(
        move || {
            let (mut folio, task) = FolioApp::boot_with_services(
                fonts.clone(),
                Arc::clone(&spell_dict),
                cli_paths.clone(),
                needs_bg_linux_fonts,
            );
            let _ = folio.handle_window_resized(iced::Size::new(initial_size.0, initial_size.1));
            (folio, task)
        },
        FolioApp::update,
        FolioApp::view,
    )
    .title(FolioApp::title)
    .theme(FolioApp::theme)
    .style(FolioApp::style)
    .subscription(FolioApp::subscription)
    .window_size((initial_size.0.max(240.0), initial_size.1.max(180.0)))
    .exit_on_close_request(false);

    if !crate::platform::uses_host_chrome() {
        app = app.decorations(false).transparent(true).centered();
    }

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

/// Launches the Folio native desktop application using the process's positional CLI paths.
pub fn run() -> iced::Result {
    let paths = match parse_cli_args(std::env::args().skip(1)) {
        Ok(CliAction::Run(paths)) => paths,
        _ => Vec::new(),
    };
    run_with_paths(paths)
}

struct RenderServicesInit<'a> {
    index_hub: Arc<DocumentIndexHub>,
    fonts: FontLibrary,
    spell_dict: Arc<SpellDictionary>,
    personal_dict: &'a PersonalDictionary,
    settings: &'a AppSettings,
    initial_typo: &'a TypographyConfig,
    search_index: Arc<ArcSwap<CitationSearchIndex>>,
    store_writer: StoreWriter,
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
                if let Some(spell) = spell_for_authors.upgrade() {
                    spell.set_cited_authors_for_doc(doc_id, authors);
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

    let file_sync_worker = worker_events::spawn_file_sync_worker(
        init.index_hub.writeback_sender(),
        &init.worker_events_tx,
    );
    let transclusion_worker =
        worker_events::spawn_transclusion_worker(init.index_hub.writeback_sender());
    init.index_hub
        .register(Arc::clone(&transclusion_worker) as Arc<dyn DocIndexSubscriber>);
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
        file_sync_worker,
        transclusion_worker,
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

fn build_citations_ui_state(
    bg: citations_ops::BackgroundBootServices,
    allow_firefox_watcher: bool,
    creds_path: Option<PathBuf>,
) -> (CitationsUiState, u64) {
    let citations_ops::BackgroundBootServices {
        cite,
        sync_creds,
        favicon_client,
        ..
    } = bg;
    let favicon_handles_order: VecDeque<String> = cite.favicon_handles.keys().cloned().collect();
    let state = CitationsUiState {
        store: cite.citation_store,
        store_writer: cite.store_writer,
        search_index: cite.search_index,
        firefox_watcher: cite.firefox_watcher,
        allow_firefox_watcher,
        favicon_client,
        cloud_sync: CloudSyncState {
            creds_path,
            creds: sync_creds,
            pending_fxa: None,
            fxa_redirect_input: String::new(),
            fxa_error: None,
            in_flight: false,
        },
        favicon_handles: cite.favicon_handles,
        favicon_handles_order,
        favicon_fetching: HashSet::new(),
        favicon_missing: HashSet::new(),
        favicon_missing_order: VecDeque::new(),
        library_filter: LibraryFilter::All,
        bookmarks_query: String::new(),
        bookmarks_page: 0,
        bookmarks_page_hits: Vec::new(),
    };
    (state, cite.words_typed_today)
}

impl FolioApp {
    fn boot_with_services(
        fonts: FontLibrary,
        spell_dict: Arc<SpellDictionary>,
        cli_paths: Vec<PathBuf>,
        needs_bg_linux_fonts: bool,
    ) -> (Self, Task<Message>) {
        let personal_dict = crate::platform::mobile_app_dirs()
            .map(|dirs| {
                PersonalDictionary::load_from_path(&dirs.config_dir.join("personal-dict.txt"))
            })
            .unwrap_or_else(PersonalDictionary::load_default);
        let citations_db_path = Some(if crate::platform::is_web_platform() {
            crate::platform::default_data_dir().join("citations.json")
        } else {
            crate::platform::default_data_dir().join("citations.sqlite")
        });
        let bg_fonts = needs_bg_linux_fonts.then(|| fonts.clone());
        let (mut app, boot_task) = Self::boot_with_config(FolioBootConfig {
            fonts,
            spell_dict,
            personal_dict,
            cli_paths,
            settings_path: default_settings_path(),
            citations_db_path,
            enable_firefox_watcher: crate::platform::supports_local_desktop_browser_watcher(),
            load_sync_creds: true,
        });
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(mut bg_fonts) = bg_fonts {
            let tx = app.worker_events_tx.clone();
            let _ = crate::platform::spawn_bg_unit("folio-sys-fonts", move || {
                bg_fonts.finish_background_linux_system_fonts();
                let _ = tx.send(WorkerEvent::SystemFontsReady);
            });
        }
        #[cfg(target_arch = "wasm32")]
        let _ = bg_fonts;

        app.set_motion_instant_mode(false);
        app.set_os_file_watcher_enabled(crate::platform::supports_local_desktop_browser_watcher());
        crate::platform::attach_host_worker_sender(app.worker_events_tx.clone());
        #[cfg(target_arch = "wasm32")]
        crate::wasm_shell::attach_live_worker_sender(app.worker_events_tx.clone());
        let ime_tx = app.worker_events_tx.clone();
        iced_winit::platform_ime::set_surrounding_observer(Some(Arc::new(move || {
            let _ = ime_tx.send(WorkerEvent::PlatformSurroundingEditsReady);
        })));
        let capture_task =
            if std::env::var_os("FOLIO_SCREENSHOT_OUT").is_some_and(|v| !v.is_empty()) {
                Task::perform(
                    crate::platform::sleep(Duration::from_millis(900)),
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
        #[cfg(not(target_arch = "wasm32"))]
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
        #[cfg(target_arch = "wasm32")]
        let (init, bg) = {
            let opts = boot_int.background_options(citations_db_path.as_deref(), false, false);
            let bg = citations_ops::boot_background_services(opts, bg_events_tx);
            let init = autosave_ops::build_initial_documents_with_recovery(
                &cli_paths,
                &settings,
                &index_hub,
                &autosave_dir,
                &sidecar_dir,
            );
            (init, bg)
        };
        let services = build_render_services(RenderServicesInit {
            index_hub,
            fonts,
            spell_dict,
            personal_dict: &personal_dict,
            settings: &settings,
            initial_typo: &initial_typo,
            search_index: Arc::clone(&bg.cite.search_index),
            store_writer: bg.cite.store_writer.clone(),
            worker_events_tx: worker_events_tx.clone(),
        });
        let atproto_session = bg.atproto_session.clone();
        let substack_config = bg.substack_config.clone();
        let (citations_ui, words_typed_today) =
            build_citations_ui_state(bg, enable_firefox_watcher, boot_int.firefox_sync_path);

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
            system_appearance: crate::platform::current_system_appearance(),
            typo: initial_typo,
            settings_path,
            autosave_dir,
            sidecar_dir,
            autosave_epoch: crate::platform::autosave_instant_now(),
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
                cached_suggestions: None,
            },
            doc_map: DocMapState::default(),
            media: MediaState::default(),
            font_preview_lru: crate::font_preview::FontPreviewCache::new(),
            block_picker_ranked_cache: Vec::new(),
            clipboard: super::ClipboardTracker::new(),
            transclusion_targets: HashMap::new(),
            external_disk_conflicts: HashMap::new(),
            dismissed_disk_conflicts: HashMap::new(),
            doc_sync_sigs: HashMap::new(),
            citations_ui,
            atproto_ui: AtprotoUiState::new(boot_int.atproto_account_path, atproto_session),
            substack_ui: SubstackUiState::new(boot_int.substack_config_path, substack_config),
            publish_runtime: PublishRuntimeState::default(),
            app_update: AppUpdateUiState::from_boot(load_sync_creds),
            entities_inspector: entities_inspector::EntitiesInspectorState::default(),
            session_timer: session_timer::SessionTimerState::default(),
            input: InputState {
                focused_editor_pane: Arc::new(AtomicU64::new(initial_focused_pane)),
                slash_dismissal: None,
                shift_held: false,
                last_input_was_touch: false,
                active_prefix: None,
                active_isearch: None,
                wordstar_hud: crate::wordstar_grammar::WordStarHudState::default(),
                pending_touch_hold: None,
            },
            motion: initial_motion,
            test_hooks: TestHooks::default(),
            words_typed_today,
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
        let mut boot_tasks = vec![
            Self::query_initial_window_scale_task(),
            iced::system::theme().then(|mode| {
                crate::theme::SystemAppearance::from_iced_mode(mode)
                    .map(|app| Task::done(Message::SystemAppearanceChanged(app)))
                    .unwrap_or_else(Task::none)
            }),
        ];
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
        self.register_all_open_documents_for_sync();
        let _ = first_doc_id;
        self.activate_active_document_on_hub();
        if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
            boot_tasks.push(self.refresh_bookmarks_drawer_cache());
        }
        self.refresh_active_doc_map();
        self.sync_metadata_abstract_editors();
        if self.is_left_drawer_open(super::LeftDrawer::Spelling) {
            self.refresh_focused_spell_suggestions();
        }
        if auto_sync_on_boot
            && self.citations_ui.cloud_sync.creds.is_some()
            && self.settings.integrations.firefox_sync_enabled
        {
            boot_tasks.push(self.spawn_cloud_sync());
        }
        if auto_sync_on_boot && self.app_update.should_auto_check(&self.settings) {
            boot_tasks.push(Task::perform(
                async {
                    crate::platform::sleep(Duration::from_secs(
                        update_ops::AUTO_UPDATE_STARTUP_DELAY_SECS,
                    ))
                    .await;
                },
                |_| Message::Update(UpdateAction::AutoCheckTick),
            ));
        }
        self.sync_platform_theme();
        self.sync_platform_shell_state();
        Task::batch(boot_tasks)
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
        self.active_theme().to_iced_theme()
    }

    fn style(&self, theme: &Theme) -> iced::theme::Style {
        iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: theme.palette().text,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![Subscription::run_with(
            self.worker_events_stream.clone(),
            worker_events::worker_event_stream,
        )];

        // Intercept OS window close requests so modified documents open the unified `Save?` dialog.
        subs.push(window::close_requests().map(|_| Message::RequestQuit));

        // Follow live OS / browser light/dark appearance changes (ignoring Mode::None).
        subs.push(iced::system::theme_changes().filter_map(|mode| {
            crate::theme::SystemAppearance::from_iced_mode(mode)
                .map(Message::SystemAppearanceChanged)
        }));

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

        // Poll embedded video decoders at ~30 fps only while at least one video is playing or seeking.
        if self.has_active_video_work() {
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

        // Accept OS file drops and observe window open, focus, resize, and DPI scale-factor changes.
        subs.push(event::listen_with(|ev, _status, id| match ev {
            Event::Window(window::Event::FileDropped(path)) => Some(Message::FileDropped(path)),
            Event::Window(window::Event::Opened { size, .. }) => {
                Some(Message::WindowOpened(id, size))
            }
            Event::Window(window::Event::Focused) => Some(Message::WindowFocused),
            Event::Window(window::Event::Resized(size)) => Some(Message::WindowResized(size)),
            Event::Window(window::Event::Rescaled(scale)) => {
                Some(Message::WindowScaleFactorObserved(scale))
            }
            _ => None,
        }));

        // Clear drag state if the mouse button or touch finger is released outside a valid drop target.
        if self.drag.is_tab() {
            subs.push(event::listen_with(|ev, _status, _id| match ev {
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                | Event::Touch(
                    iced::touch::Event::FingerLifted { .. }
                    | iced::touch::Event::FingerLost { .. },
                ) => Some(Message::TabDragCancel),
                _ => None,
            }));
        }

        // Keep active block drags tracking and releasing cleanly even if the finger or pointer
        // slides over the titlebar, status HUD, or outside the document canvas bounds.
        if self.drag.is_block() {
            subs.push(event::listen_with(|ev, status, _id| {
                if status == event::Status::Captured {
                    return None;
                }
                match ev {
                    Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                        Some(Message::TouchBlockDragMove(position.y))
                    }
                    Event::Mouse(mouse::Event::CursorMoved { position }) => {
                        Some(Message::BlockDragMove(position.y))
                    }
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    | Event::Touch(
                        iced::touch::Event::FingerLifted { .. }
                        | iced::touch::Event::FingerLost { .. },
                    ) => Some(Message::BlockDragRelease),
                    _ => None,
                }
            }));
        }

        Subscription::batch(subs)
    }
}
