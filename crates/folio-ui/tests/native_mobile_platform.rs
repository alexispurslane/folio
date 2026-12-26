//! Level 1 BDD scenario specs and Level 2 stateless property-based tests for Story #28:
//! - Target-agnostic `PlatformImeBackend` and `HostClipboardBackend` (`iced_winit`)
//! - `SafeInsets` sanitization, viewport shrinking under soft keyboard, and panel preservation
//! - 3-tier renderer fallback backend ordering (`iced_wgpu::window::ordered_backend_candidates`)
//! - Mobile POSIX app-sandbox directories and host file-picker capabilities (`platform.rs`)

use folio_core::{BlockType, DocPos};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    ClipboardKind as FolioClipboardKind, FolioBootConfig, INSERT_PICKER_PASTE_BUTTON_ID,
    IntegrationsAction, LeftDrawer, Message, RightDrawer, SETTINGS_FIREFOX_SIGNIN_ID,
    SETTINGS_FIREFOX_STATUS_ID, SettingsTab, ThemeChoice, WorkerEvent, coalesce_worker_events,
};
use folio_ui::platform::{
    HostDocSaveRef, HostDocumentUri, HostSaveOutcome, MobileAppDirs, PlatformHostCallbacks,
    SafeInsets,
    attach_host_worker_sender, clear_host_callbacks, clear_mobile_app_dirs,
    current_system_appearance, default_cache_dir, default_config_dir, default_data_dir,
    default_documents_dir, deliver_clipboard_meta_changed, deliver_host_save_completed,
    deliver_lifecycle_suspended, deliver_oauth_auth_sheet_cancelled, deliver_oauth_callback_url,
    deliver_picked_file_with_uri, deliver_redo_request, deliver_system_appearance,
    deliver_undo_request, platform_undo_state, set_current_system_appearance, set_host_callbacks,
    set_mobile_app_dirs, surrounding_snapshot_json, uses_host_file_picker, uses_virtual_ime,
};
use folio_ui::{FolioApp, PaperTheme, SystemAppearance, ThemePreference};
use iced::Size;
use iced_wgpu::wgpu;
use iced_wgpu::window::ordered_backend_candidates;
use iced_winit::clipboard::{
    Clipboard, HostClipboardBackend, clear_host_clipboard_backend, read_host_clipboard,
    set_host_clipboard_backend, write_host_clipboard,
};
use iced_winit::core::clipboard::Kind as ClipboardKind;
use iced_winit::core::{Event as CoreEvent, input_method};
use iced_winit::platform_ime::{
    PlatformImeBackend, SurroundingEdit, SurroundingText, apply_input_method_request,
    clear_ime_backend, has_ime_backend, latest_surrounding_text, owns_window_ime, push_core_event,
    push_surrounding_edit, set_ime_backend, set_surrounding_observer, take_pending_core_events,
};
use proptest::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use tempfile::TempDir;

/// Serializes tests that touch process-wide platform hooks (`PlatformImeBackend`,
/// `HostClipboardBackend`, `MobileAppDirs`, `PlatformHostCallbacks`).
fn lock_global_platform_hooks() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

struct HookCleanupGuard;

impl Drop for HookCleanupGuard {
    fn drop(&mut self) {
        clear_ime_backend();
        set_surrounding_observer(None);
        let _ = iced_winit::platform_ime::take_pending_surrounding_edits();
        let _ = take_pending_core_events();
        clear_host_clipboard_backend();
        clear_host_callbacks();
        clear_mobile_app_dirs();
    }
}

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

fn boot_app_with_text(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("mobile-draft.md");
    std::fs::write(&path, md).expect("write fixture");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_motion_instant_mode(true);
    (dir, app)
}

#[derive(Default)]
struct RecordingImeBackend {
    enabled_calls: Mutex<Vec<(bool, input_method::Purpose)>>,
    cursor_rects: Mutex<Vec<(f32, f32, f32, f32)>>,
    surrounding_updates: Mutex<Vec<Option<SurroundingText>>>,
    show_keyboard_requests: AtomicUsize,
}

impl PlatformImeBackend for RecordingImeBackend {
    fn set_ime_enabled(&self, enabled: bool, purpose: input_method::Purpose) {
        self.enabled_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((enabled, purpose));
    }

    fn set_cursor_rect(&self, x: f32, y: f32, width: f32, height: f32) {
        self.cursor_rects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((x, y, width, height));
    }

    fn set_surrounding_text(&self, state: Option<&SurroundingText>) {
        self.surrounding_updates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(state.cloned());
    }

    fn request_show_keyboard(&self) {
        self.show_keyboard_requests.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct MockClipboardBackend {
    text: Mutex<Option<String>>,
}

impl HostClipboardBackend for MockClipboardBackend {
    fn read(&self) -> Option<String> {
        self.text.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn write(&self, text: &str) {
        *self.text.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.to_owned());
    }
}

type RecordedDocSave = (HostDocSaveRef, String, String, Vec<u8>);

#[derive(Default)]
struct RecordingHostCallbacks {
    open_requests: Mutex<Vec<(u64, String)>>,
    saved_files: Mutex<Vec<(String, String, Vec<u8>)>>,
    doc_save_as_files: Mutex<Vec<RecordedDocSave>>,
    save_to_host_uri_supported: AtomicBool,
    uri_saves: Mutex<Vec<(HostDocSaveRef, HostDocumentUri, Vec<u8>)>>,
    themes: Mutex<Vec<(String, bool)>>,
    follows_system: Mutex<Vec<bool>>,
    back_targets: Mutex<Vec<bool>>,
    undo_states: Mutex<Vec<(bool, bool)>>,
    opened_urls: Mutex<Vec<String>>,
    auth_sheet_supported: AtomicBool,
    auth_sheet_requests: Mutex<Vec<(String, String)>>,
}

impl PlatformHostCallbacks for RecordingHostCallbacks {
    fn open_file_picker(&self, request_id: u64, accept: &str) {
        self.open_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((request_id, accept.to_owned()));
    }

    fn save_file_bytes(&self, suggested_name: &str, mime_type: &str, bytes: &[u8]) {
        self.saved_files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((suggested_name.to_owned(), mime_type.to_owned(), bytes.to_vec()));
    }

    fn save_file_bytes_for_doc(
        &self,
        save_ref: HostDocSaveRef,
        suggested_name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) {
        self.doc_save_as_files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((
                save_ref,
                suggested_name.to_owned(),
                mime_type.to_owned(),
                bytes.to_vec(),
            ));
        self.save_file_bytes(suggested_name, mime_type, bytes);
    }

    fn save_to_host_uri(
        &self,
        save_ref: HostDocSaveRef,
        uri: &HostDocumentUri,
        bytes: &[u8],
    ) -> bool {
        if !self.save_to_host_uri_supported.load(Ordering::Acquire) {
            return false;
        }
        self.uri_saves
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((save_ref, uri.clone(), bytes.to_vec()));
        true
    }

    fn set_theme(&self, hex_bg: &str, is_dark: bool) {
        self.themes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((hex_bg.to_owned(), is_dark));
    }

    fn set_theme_follows_system(&self, follows_system: bool) {
        self.follows_system
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(follows_system);
    }

    fn set_back_target(&self, has_target: bool) {
        self.back_targets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(has_target);
    }

    fn set_undo_state(&self, can_undo: bool, can_redo: bool) {
        self.undo_states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((can_undo, can_redo));
    }

    fn open_url(&self, url: &str) {
        self.opened_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(url.to_owned());
    }

    fn open_oauth_auth_sheet(&self, auth_url: &str, redirect_prefix: &str) -> bool {
        self.auth_sheet_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((auth_url.to_owned(), redirect_prefix.to_owned()));
        self.auth_sheet_supported.load(Ordering::Acquire)
    }
}

// --- Level 1 BDD Scenario Specs ---

#[test]
fn native_platform_ime_and_host_clipboard_round_trip_without_wasm32() {
    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    // Given a registered mock native PlatformImeBackend and observer on host Linux
    let backend = Arc::new(RecordingImeBackend::default());
    set_ime_backend(Arc::clone(&backend) as Arc<dyn PlatformImeBackend>);
    assert!(has_ime_backend());
    assert!(uses_virtual_ime());

    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_clone = Arc::clone(&wake_count);
    set_surrounding_observer(Some(Arc::new(move || {
        wake_clone.fetch_add(1, Ordering::Relaxed);
    })));

    // And a booted FolioApp whose editor holds focus on a paragraph with a typo
    let (_dir, mut app) = boot_app_with_text("Hello teh world");
    app.set_active_cursor_and_mark(DocPos::new(0, "Hello teh".len()), None);
    app.sync_platform_shell_state();

    // Then the backend and synchronous O(1) cache receive the exact SurroundingText snapshot
    let expected_surrounding = SurroundingText {
        text: "Hello teh world".to_owned(),
        cursor_utf16: 9,
        anchor_utf16: 9,
        has_previous_block: false,
    };
    assert_eq!(latest_surrounding_text(), Some(expected_surrounding.clone()));
    assert_eq!(
        backend
            .surrounding_updates
            .lock()
            .unwrap()
            .last()
            .cloned()
            .flatten(),
        Some(expected_surrounding)
    );
    let json: serde_json::Value =
        serde_json::from_str(&surrounding_snapshot_json()).expect("valid surrounding JSON");
    assert_eq!(json["active"], true);
    assert_eq!(json["text"], "Hello teh world");
    assert_eq!(json["cursorUtf16"], 9);

    // When a keyboard-blocking modal opens, SurroundingText clears to None
    let _ = app.update(Message::ToggleSettings);
    assert_eq!(latest_surrounding_text(), None);
    assert_eq!(
        backend
            .surrounding_updates
            .lock()
            .unwrap()
            .last()
            .cloned()
            .flatten(),
        None
    );

    // When the modal closes, SurroundingText resumes
    let _ = app.update(Message::CloseSettings);
    assert!(latest_surrounding_text().is_some());

    // When native IME pushes autocorrect Replace, InsertBlockBreak, and MergePreviousBlock
    push_surrounding_edit(SurroundingEdit::Replace {
        delete_before_chars: 2,
        delete_after_chars: 0,
        text: "he".to_owned(),
    });
    assert_eq!(wake_count.load(Ordering::Relaxed), 1);
    let _ = app.drain_platform_surrounding_edits();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Hello the world".to_owned())]
    );

    push_surrounding_edit(SurroundingEdit::InsertBlockBreak);
    let _ = app.drain_platform_surrounding_edits();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Hello the".to_owned()),
            (BlockType::Text, " world".to_owned()),
        ]
    );

    push_surrounding_edit(SurroundingEdit::MergePreviousBlock);
    let _ = app.drain_platform_surrounding_edits();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Hello the world".to_owned())]
    );

    // When native IME pushes Preedit and Commit core events, they drain in FIFO order
    push_core_event(CoreEvent::InputMethod(input_method::Event::Preedit(
        "nihon".to_owned(),
        Some(0..5),
    )));
    push_core_event(CoreEvent::InputMethod(input_method::Event::Commit(
        "日本".to_owned(),
    )));
    let drained = take_pending_core_events();
    assert_eq!(
        drained,
        vec![
            CoreEvent::InputMethod(input_method::Event::Preedit(
                "nihon".to_owned(),
                Some(0..5),
            )),
            CoreEvent::InputMethod(input_method::Event::Commit("日本".to_owned())),
        ]
    );
    assert!(take_pending_core_events().is_empty());

    // And HostClipboardBackend round-trips through Clipboard read/write
    let clip_backend = Arc::new(MockClipboardBackend::default());
    set_host_clipboard_backend(Arc::clone(&clip_backend) as Arc<dyn HostClipboardBackend>);
    let mut clipboard = Clipboard::unconnected();
    clipboard.write(ClipboardKind::Standard, "Copied from Folio".to_owned());
    assert_eq!(
        clipboard.read(ClipboardKind::Standard).as_deref(),
        Some("Copied from Folio")
    );
    write_host_clipboard("Updated clipboard");
    assert_eq!(read_host_clipboard().as_deref(), Some("Updated clipboard"));
    assert_eq!(
        clipboard.read(ClipboardKind::Standard).as_deref(),
        Some("Updated clipboard")
    );
}

#[test]
fn safe_insets_shrinks_viewport_above_keyboard_sanitizes_invalid_values_and_preserves_panels() {
    // Given a mobile-sized window with both desktop panel flags enabled and a multi-paragraph doc
    let md = (0..40)
        .map(|i| format!("Paragraph {i} with enough prose to scroll below the keyboard."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (_dir, mut app) = boot_app_with_text(&md);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
    let _ = app.update(Message::WindowResized(Size::new(390.0, 844.0)));
    let panels_before = app.inspect_ui_state().panels;
    assert!(panels_before.outline_open && panels_before.right_panel_open);

    let active_tab_id = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .expect("active tab")
        .tab_id;
    let height_without_insets = app.tab_models[&active_tab_id].last_viewport_height;

    // When status bar + home indicator + soft keyboard insets arrive via Message
    let kb_insets = SafeInsets {
        top: 47.0,
        right: 0.0,
        bottom: 34.0,
        left: 0.0,
        ime_bottom: 300.0,
    };
    app.set_active_cursor_and_mark(DocPos::new(35, 0), None);
    let _ = app.update(Message::PlatformSafeInsetsChanged(kb_insets));

    // Then app.safe_insets() reflects the exact insets
    assert_eq!(app.safe_insets(), kb_insets);
    // And the effective editor viewport height shrinks by top + bottom.max(ime_bottom)
    let height_with_kb = app.tab_models[&active_tab_id].last_viewport_height;
    let expected_shrink = 47.0 + 300.0_f32.max(34.0);
    assert!(
        ((height_without_insets - height_with_kb) - expected_shrink).abs() <= 0.5,
        "expected viewport height to shrink by {expected_shrink} px, went from {height_without_insets} to {height_with_kb}"
    );
    // And deep caret scrolled into view above the keyboard
    assert!(
        app.tab_models[&active_tab_id].scroll_y > 0.0,
        "opening soft keyboard must scroll deep caret into view"
    );
    // And persisted desktop settings.panels stayed intact
    assert_eq!(app.inspect_ui_state().panels, panels_before);
    app.check_state_invariants();
    app.check_internal_invariants();

    // When invalid negative/NaN/infinite values arrive through WorkerEvent
    let _ = app.update(Message::Worker(WorkerEvent::PlatformSafeInsetsChanged(
        SafeInsets {
            top: -10.0,
            right: f32::NAN,
            bottom: f32::INFINITY,
            left: f32::NEG_INFINITY,
            ime_bottom: 120.0,
        },
    )));
    assert_eq!(
        app.safe_insets(),
        SafeInsets {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
            ime_bottom: 120.0,
        }
    );
    assert_eq!(app.inspect_ui_state().panels, panels_before);
    app.check_state_invariants();
    app.check_internal_invariants();
}

#[test]
fn renderer_fallback_orders_mobile_and_forced_tiers_deterministically() {
    let all = wgpu::Backends::all();

    // Android defaults to Vulkan -> OpenGL ES 3.0 before falling back to tiny-skia CPU
    assert_eq!(
        ordered_backend_candidates(all, None, None, "android"),
        vec![wgpu::Backends::VULKAN, wgpu::Backends::GL]
    );

    // iOS defaults to Metal before falling back to tiny-skia CPU
    assert_eq!(
        ordered_backend_candidates(all, None, None, "ios"),
        vec![wgpu::Backends::METAL]
    );

    // Explicit FOLIO_FORCE_RENDER_TIER overrides platform defaults and WGPU_BACKEND
    assert_eq!(
        ordered_backend_candidates(all, Some(wgpu::Backends::GL), Some("vulkan"), "android"),
        vec![wgpu::Backends::VULKAN]
    );
    assert_eq!(
        ordered_backend_candidates(all, None, Some("gles"), "android"),
        vec![wgpu::Backends::GL]
    );
    assert_eq!(
        ordered_backend_candidates(all, None, Some("metal"), "ios"),
        vec![wgpu::Backends::METAL]
    );
    assert_eq!(
        ordered_backend_candidates(all, Some(wgpu::Backends::VULKAN), Some("cpu"), "android"),
        Vec::<wgpu::Backends>::new()
    );

    // WGPU_BACKEND env override wins when FOLIO_FORCE_RENDER_TIER is unset
    assert_eq!(
        ordered_backend_candidates(all, Some(wgpu::Backends::GL), None, "android"),
        vec![wgpu::Backends::GL]
    );

    // Desktop preserves configured backends unchanged
    assert_eq!(
        ordered_backend_candidates(all, None, None, "linux"),
        vec![all]
    );
}

#[test]
fn mobile_posix_app_dirs_and_host_file_picker_open_and_save_on_real_disk() {
    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    // Given registered MobileAppDirs pointing at isolated POSIX sandbox directories
    let sandbox = TempDir::new().expect("sandbox temp dir");
    let dirs = MobileAppDirs {
        config_dir: sandbox.path().join("config"),
        data_dir: sandbox.path().join("data"),
        cache_dir: sandbox.path().join("cache"),
        documents_dir: sandbox.path().join("documents"),
        bundled_font_dir: Some(sandbox.path().join("bundled/fonts")),
        bundled_dict_dir: Some(sandbox.path().join("bundled")),
    };
    set_mobile_app_dirs(dirs.clone());

    // Then all four platform directory resolvers return the mobile sandbox paths
    assert_eq!(default_config_dir(), Some(dirs.config_dir.clone()));
    assert_eq!(default_data_dir(), dirs.data_dir);
    assert_eq!(default_cache_dir(), dirs.cache_dir);
    assert_eq!(default_documents_dir(), dirs.documents_dir);

    // And when host file-picker callbacks are registered
    let host = Arc::new(RecordingHostCallbacks::default());
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);
    assert!(uses_host_file_picker());

    let (_app_dir, mut app) = boot_app_with_text("# Initial\n\nBody.");

    // When the user triggers OpenFileDialog, the host file picker receives a request
    let _ = app.update(Message::OpenFileDialog);
    let open_reqs = host.open_requests.lock().unwrap().clone();
    assert_eq!(open_reqs.len(), 1);
    assert!(open_reqs[0].0 >= 1);
    assert!(open_reqs[0].1.contains(".md"));

    // When the host returns external file bytes via WorkerEvent::ExternalBytesOpened
    let _ = app.update(Message::Worker(WorkerEvent::ExternalBytesOpened {
        name: "../nested/field-notes.md".to_owned(),
        bytes: b"# Field Notes\n\nObserved on real POSIX disk.".to_vec(),
        host_uri: None,
    }));

    // Then Folio persists the opened Markdown file to real POSIX disk inside documents_dir (not WasmVfs)
    let expected_path = dirs.documents_dir.join("field-notes.md");
    assert!(
        expected_path.exists(),
        "external bytes must materialize on real POSIX disk at {}",
        expected_path.display()
    );
    assert_eq!(
        std::fs::read_to_string(&expected_path).expect("read posix file"),
        "# Field Notes\n\nObserved on real POSIX disk."
    );
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_path.as_deref(), Some(expected_path.as_path()));
    assert_eq!(snap.active_doc_title.as_deref(), Some("field-notes.md"));

    // When the user triggers SaveAs and ExportHtml, bytes transfer through host save callback
    let _ = app.update(Message::SaveAsActiveDocument);
    let _ = app.update(Message::ExportHtml);
    let saved = host.saved_files.lock().unwrap().clone();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].0, "field-notes.md");
    assert!(saved[0].1.contains("text/markdown"));
    assert!(String::from_utf8_lossy(&saved[0].2).contains("Field Notes"));
    assert_eq!(saved[1].0, "field-notes.html");
    assert!(saved[1].1.contains("text/html"));
    assert!(String::from_utf8_lossy(&saved[1].2).contains("Field Notes"));

    // And changing theme notifies the host status-bar callback
    let _ = app.update(Message::SelectTheme(ThemeChoice(ThemePreference::OledBlack)));
    assert_eq!(
        host.themes.lock().unwrap().last().cloned(),
        Some(("#000000".to_owned(), true))
    );
    assert_eq!(host.follows_system.lock().unwrap().last().copied(), Some(false));
}

// --- Level 2 Stateless Property-Based Tests ---

fn arb_dirty_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        4 => -500.0_f32..=1200.0_f32,
        1 => Just(0.0_f32),
        1 => Just(-0.0_f32),
        1 => Just(f32::NAN),
        1 => Just(f32::INFINITY),
        1 => Just(f32::NEG_INFINITY),
    ]
}

fn ref_sanitize(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn pbt_safe_insets_sanitization_is_finite_non_negative_and_idempotent(
        top in arb_dirty_f32(),
        right in arb_dirty_f32(),
        bottom in arb_dirty_f32(),
        left in arb_dirty_f32(),
        ime_bottom in arb_dirty_f32(),
    ) {
        let raw = SafeInsets {
            top,
            right,
            bottom,
            left,
            ime_bottom,
        };
        let s = raw.sanitized();
        let expected = SafeInsets {
            top: ref_sanitize(top),
            right: ref_sanitize(right),
            bottom: ref_sanitize(bottom),
            left: ref_sanitize(left),
            ime_bottom: ref_sanitize(ime_bottom),
        };
        prop_assert_eq!(s, expected);
        prop_assert_eq!(s.sanitized(), s);
        prop_assert!(s.top.is_finite() && s.top >= 0.0);
        prop_assert!(s.right.is_finite() && s.right >= 0.0);
        prop_assert!(s.bottom.is_finite() && s.bottom >= 0.0);
        prop_assert!(s.left.is_finite() && s.left >= 0.0);
        prop_assert!(s.ime_bottom.is_finite() && s.ime_bottom >= 0.0);
        prop_assert_eq!(s.effective_bottom(), expected.bottom.max(expected.ime_bottom));
        prop_assert_eq!(s.vertical_total(), expected.top + expected.bottom.max(expected.ime_bottom));
    }
}

struct HeadlessUiHarness {
    viewport_size: Size,
    renderer: iced_test::renderer::Renderer,
    clipboard: Clipboard,
}

impl HeadlessUiHarness {
    fn new(viewport_size: Size) -> Self {
        use iced::{Font, Settings as IcedSettings};
        use iced_test::core::renderer::Headless as _;
        use iced_test::renderer::Renderer as HeadlessRenderer;

        let settings = IcedSettings::default();
        let renderer =
            iced_test::futures::futures::executor::block_on(HeadlessRenderer::new(
                Font::DEFAULT,
                settings.default_text_size,
                Some("tiny-skia"),
            ))
            .expect("create tiny-skia headless renderer");
        Self {
            viewport_size,
            renderer,
            clipboard: Clipboard::unconnected(),
        }
    }

    fn step(&mut self, app: &mut FolioApp, events: &[CoreEvent]) {
        use iced_winit::core::{mouse, renderer};
        use iced_winit::runtime::{UserInterface, user_interface};

        let mut messages = Vec::new();
        {
            let mut ui = UserInterface::build(
                app.view(),
                self.viewport_size,
                user_interface::Cache::default(),
                &mut self.renderer,
            );
            let (state, _statuses) = ui.update(
                events,
                mouse::Cursor::Unavailable,
                &mut self.renderer,
                &mut self.clipboard,
                &mut messages,
            );
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Light,
                &renderer::Style {
                    text_color: iced::Color::BLACK,
                },
                mouse::Cursor::Unavailable,
            );
            if let user_interface::State::Updated { input_method, .. } = state
                && !events.is_empty()
            {
                let is_redraw = events.iter().any(|ev| {
                    matches!(
                        ev,
                        CoreEvent::Window(iced_winit::core::window::Event::RedrawRequested(_))
                    )
                });
                if is_redraw
                    || iced_winit::should_apply_input_method_in_non_redraw_batch(&input_method)
                {
                    apply_input_method_request(&input_method);
                }
            }
        }
        for msg in messages {
            let _ = app.update(msg);
        }
    }
}

#[test]
fn regression_soft_keyboard_does_not_flicker_across_safe_insets_redraws_or_captured_overlays() {
    use folio_ui::command_palette::PaletteMessage;
    use iced::{Point, touch};
    use iced_winit::core::{InputMethod, Rectangle, window};

    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    let backend = Arc::new(RecordingImeBackend::default());
    set_ime_backend(Arc::clone(&backend) as Arc<dyn PlatformImeBackend>);
    assert!(
        owns_window_ime(),
        "registered PlatformImeBackend must own window IME so winit set_ime_allowed never fights it"
    );

    let (_dir, mut app) = boot_app_with_text("First paragraph.\n\nSecond paragraph for mobile IME.");
    let viewport_size = Size::new(390.0, 844.0);
    let _ = app.update(Message::WindowResized(viewport_size));
    app.sync_platform_shell_state();
    let mut harness = HeadlessUiHarness::new(viewport_size);

    let redraw = CoreEvent::Window(window::Event::RedrawRequested(
        std::time::Instant::now(),
    ));
    harness.step(&mut app, std::slice::from_ref(&redraw));
    assert_eq!(
        *backend.enabled_calls.lock().unwrap(),
        vec![(true, input_method::Purpose::Normal)],
    );

    // Second redraw picks up measured caret geometry without re-emitting set_ime_enabled
    harness.step(&mut app, std::slice::from_ref(&redraw));
    let converged_rect_calls = backend.cursor_rects.lock().unwrap().len();

    // Stationary redraw emits zero enabled or cursor_rect updates
    harness.step(&mut app, std::slice::from_ref(&redraw));
    assert_eq!(
        *backend.enabled_calls.lock().unwrap(),
        vec![(true, input_method::Purpose::Normal)],
    );
    assert_eq!(
        backend.cursor_rects.lock().unwrap().len(),
        converged_rect_calls,
    );

    // Captured overlay frame + SafeInsets keyboard animation never toggle IME off and on
    apply_input_method_request(&InputMethod::Disabled);
    for step in 1..=6 {
        let _ = app.update(Message::Worker(WorkerEvent::PlatformSafeInsetsChanged(
            SafeInsets {
                top: 48.0,
                right: 0.0,
                bottom: 24.0,
                left: 0.0,
                ime_bottom: step as f32 * 50.0,
            },
        )));
        harness.step(&mut app, std::slice::from_ref(&redraw));
    }
    assert_eq!(
        *backend.enabled_calls.lock().unwrap(),
        vec![(true, input_method::Purpose::Normal)],
    );

    // Vertical touch pan scrolls prose without popping a dismissed keyboard back open
    harness.step(
        &mut app,
        &[
            CoreEvent::Touch(touch::Event::FingerPressed {
                id: touch::Finger(1),
                position: Point::new(180.0, 260.0),
            }),
            CoreEvent::Touch(touch::Event::FingerMoved {
                id: touch::Finger(1),
                position: Point::new(180.0, 180.0),
            }),
            CoreEvent::Touch(touch::Event::FingerLifted {
                id: touch::Finger(1),
                position: Point::new(180.0, 180.0),
            }),
        ],
    );
    assert_eq!(backend.show_keyboard_requests.load(Ordering::Relaxed), 0);

    // Direct touch tap on prose explicitly asks the host to raise a dismissed soft keyboard
    harness.step(
        &mut app,
        &[
            CoreEvent::Touch(touch::Event::FingerPressed {
                id: touch::Finger(2),
                position: Point::new(180.0, 220.0),
            }),
            CoreEvent::Touch(touch::Event::FingerLifted {
                id: touch::Finger(2),
                position: Point::new(180.0, 220.0),
            }),
        ],
    );
    assert!(backend.show_keyboard_requests.load(Ordering::Relaxed) >= 1);

    // Switching from DocumentWidget to Command Palette's focused TextInput avoids false->true bounce
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    apply_input_method_request(&InputMethod::Enabled {
        cursor: Rectangle::new(Point::new(40.0, 80.0), Size::new(2.0, 20.0)),
        purpose: input_method::Purpose::Normal,
        preedit: None,
    });
    assert_eq!(
        *backend.enabled_calls.lock().unwrap(),
        vec![(true, input_method::Purpose::Normal)],
    );

    // Opening a non-input modal (Settings) disables IME cleanly once on redraw
    let _ = app.update(Message::ToggleSettings);
    harness.step(&mut app, std::slice::from_ref(&redraw));
    assert_eq!(
        *backend.enabled_calls.lock().unwrap(),
        vec![
            (true, input_method::Purpose::Normal),
            (false, input_method::Purpose::Normal),
        ],
    );
}

#[derive(Debug, Clone)]
enum ImePbtOp {
    SetSurrounding(bool),
    FrameDisabled,
    FrameEnabled {
        x: i16,
        y: i16,
        secure: bool,
    },
}

fn arb_ime_pbt_op() -> impl Strategy<Value = ImePbtOp> {
    prop_oneof![
        Just(ImePbtOp::SetSurrounding(true)),
        Just(ImePbtOp::SetSurrounding(false)),
        Just(ImePbtOp::FrameDisabled),
        (0_i16..=400, 0_i16..=800, any::<bool>()).prop_map(|(x, y, secure)| {
            ImePbtOp::FrameEnabled { x, y, secure }
        }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn pbt_platform_ime_deduplicates_transitions_and_honors_surrounding_latch(
        ops in prop::collection::vec(arb_ime_pbt_op(), 1..40),
    ) {
        use iced::{Point, Size};
        use iced_winit::core::{InputMethod, Rectangle};
        use iced_winit::platform_ime::set_surrounding_text;

        let _lock = lock_global_platform_hooks();
        let _guard = HookCleanupGuard;

        let backend = Arc::new(RecordingImeBackend::default());
        set_ime_backend(Arc::clone(&backend) as Arc<dyn PlatformImeBackend>);

        let mut model_surrounding = false;
        let mut model_last_purpose = input_method::Purpose::Normal;
        let mut model_last_rect: Option<(f32, f32, f32, f32)> = None;
        let mut expected_enabled: Vec<(bool, input_method::Purpose)> = Vec::new();
        let mut expected_rects: Vec<(f32, f32, f32, f32)> = Vec::new();

        for op in ops {
            match op {
                ImePbtOp::SetSurrounding(active) => {
                    model_surrounding = active;
                    if active {
                        set_surrounding_text(Some(SurroundingText {
                            text: "Paragraph".to_owned(),
                            cursor_utf16: 3,
                            anchor_utf16: 3,
                            has_previous_block: false,
                        }));
                    } else {
                        set_surrounding_text(None);
                    }
                }
                ImePbtOp::FrameDisabled => {
                    apply_input_method_request(&InputMethod::Disabled);
                    let eff_enabled = model_surrounding;
                    let purpose = if eff_enabled {
                        model_last_purpose
                    } else {
                        input_method::Purpose::Normal
                    };
                    if expected_enabled.last().copied() != Some((eff_enabled, purpose)) {
                        expected_enabled.push((eff_enabled, purpose));
                    }
                    if eff_enabled
                        && let Some(r) = model_last_rect
                        && expected_rects.last().copied() != Some(r)
                    {
                        expected_rects.push(r);
                    }
                }
                ImePbtOp::FrameEnabled { x, y, secure } => {
                    let purpose = if secure {
                        input_method::Purpose::Secure
                    } else {
                        input_method::Purpose::Normal
                    };
                    let rect = Rectangle::new(
                        Point::new(f32::from(x), f32::from(y)),
                        Size::new(2.0, 20.0),
                    );
                    apply_input_method_request(&InputMethod::Enabled {
                        cursor: rect,
                        purpose,
                        preedit: None,
                    });
                    model_last_purpose = purpose;
                    let r_tuple = (rect.x, rect.y, rect.width, rect.height);
                    model_last_rect = Some(r_tuple);
                    if expected_enabled.last().copied() != Some((true, purpose)) {
                        expected_enabled.push((true, purpose));
                    }
                    if expected_rects.last().copied() != Some(r_tuple) {
                        expected_rects.push(r_tuple);
                    }
                }
            }
        }

        let actual_enabled = backend.enabled_calls.lock().unwrap().clone();
        let actual_rects = backend.cursor_rects.lock().unwrap().clone();

        // Zero consecutive duplicate (enabled, purpose) calls
        for pair in actual_enabled.windows(2) {
            prop_assert_ne!(pair[0], pair[1]);
        }
        // Zero consecutive duplicate cursor_rect calls
        for pair in actual_rects.windows(2) {
            prop_assert_ne!(pair[0], pair[1]);
        }
        prop_assert_eq!(actual_enabled, expected_enabled);
        prop_assert_eq!(actual_rects, expected_rects);
    }
}

fn sim_has_id(app: &FolioApp, viewport: Size, id: &str) -> bool {
    iced_test::Simulator::with_size(iced::Settings::default(), viewport, app.view())
        .find(iced_test::selector::id(id.to_owned()))
        .is_ok()
}

fn sim_has_text(app: &FolioApp, viewport: Size, needle: &str) -> bool {
    iced_test::Simulator::with_size(iced::Settings::default(), viewport, app.view())
        .find(needle)
        .is_ok()
}

#[test]
fn firefox_sync_settings_displays_inline_error_and_in_flight_status_and_clears_on_edit_or_restart() {
    use folio_integrations::firefox_sync::{FirefoxSyncCredentials, SyncEndpoints};

    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;
    let host = Arc::new(RecordingHostCallbacks::default());
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);

    let viewport = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_text("Draft");
    let _ = app.update(Message::WindowResized(viewport));
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Integrations));
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    assert_eq!(host.opened_urls.lock().unwrap().len(), 1);

    // Submitting empty input renders inline validation error inside Settings
    let _ = app.update(Message::CompleteFirefoxSyncSignIn);
    assert!(sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));
    assert!(sim_has_text(
        &app,
        viewport,
        "Paste the redirect URL or code from your browser"
    ));

    // Editing the redirect input clears the inline error
    let _ = app.update(Message::FxaRedirectInputChanged(
        "https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=abc&state=st".into(),
    ));
    assert!(!sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));

    // Submitting starts connecting state and ignores duplicate submission while in flight
    let _ = app.update(Message::CompleteFirefoxSyncSignIn);
    assert!(sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));
    assert!(sim_has_text(&app, viewport, "Connecting Mozilla Accounts…"));
    assert!(sim_has_text(&app, viewport, "Connecting…"));
    let _ = app.update(Message::CompleteFirefoxSyncSignIn);
    assert!(sim_has_text(&app, viewport, "Connecting Mozilla Accounts…"));

    // Sign-in failure displays inline error and restores Connect button
    let _ = app.update(Message::FirefoxSignInFinished(Err(
        "TLS handshake failed".into(),
    )));
    assert!(sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));
    assert!(sim_has_text(&app, viewport, "TLS handshake failed"));
    assert!(sim_has_text(&app, viewport, "Connect"));

    // Editing input clears error again
    let _ = app.update(Message::FxaRedirectInputChanged("retry-input".into()));
    assert!(!sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));

    // Restarting sign-in clears an active error
    let _ = app.update(Message::FirefoxSignInFinished(Err(
        "network timeout".into(),
    )));
    assert!(sim_has_text(&app, viewport, "network timeout"));
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    assert!(!sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));

    // Signed-in sync failure renders inline and clears on disconnect
    app.set_firefox_sync_session_for_tests(Some(FirefoxSyncCredentials {
        email: Some("writer@example.org".into()),
        refresh_token: "rt".into(),
        kid: "kid".into(),
        k_b64: "k".into(),
        last_history_modified: None,
        last_bookmarks_modified: None,
        endpoints: SyncEndpoints::default(),
    }));
    let _ = app.update(Message::CloudSyncFinished(Err("sync 503".into())));
    assert!(sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));
    assert!(sim_has_text(&app, viewport, "sync 503"));
    let _ = app.update(Message::DisconnectFirefoxSync);
    assert!(!sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));
}

#[test]
fn regression_non_redraw_event_batch_never_disables_focused_text_input_ime() {
    use iced::Point;
    use iced_winit::core::{InputMethod, Rectangle, mouse};

    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    let enabled = InputMethod::Enabled {
        cursor: Rectangle::new(Point::new(20.0, 120.0), Size::new(2.0, 20.0)),
        purpose: input_method::Purpose::Normal,
        preedit: None,
    };
    assert!(
        !iced_winit::should_apply_input_method_in_non_redraw_batch(&InputMethod::Disabled),
        "non-redraw event batches must never disable IME"
    );
    assert!(
        iced_winit::should_apply_input_method_in_non_redraw_batch(&enabled),
        "non-redraw event batches must still forward Enabled IME updates"
    );

    let backend = Arc::new(RecordingImeBackend::default());
    set_ime_backend(Arc::clone(&backend) as Arc<dyn PlatformImeBackend>);
    let host = Arc::new(RecordingHostCallbacks::default());
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);

    let viewport = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_text("Draft");
    let _ = app.update(Message::WindowResized(viewport));
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Integrations));
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    assert_eq!(latest_surrounding_text(), None);

    // Simulate authoritative RedrawRequested pass enabling IME for focused `fxa-redirect-input`
    apply_input_method_request(&enabled);
    assert_eq!(
        *backend.enabled_calls.lock().unwrap(),
        vec![(true, input_method::Purpose::Normal)]
    );

    // Non-redraw CursorMoved batch returns InputMethod::Disabled from TextInput, which must NOT
    // disable IME and trigger a hide/show loop.
    let mut harness = HeadlessUiHarness::new(viewport);
    harness.step(
        &mut app,
        &[CoreEvent::Mouse(mouse::Event::CursorMoved {
            position: Point::new(100.0, 150.0),
        })],
    );
    assert_eq!(
        *backend.enabled_calls.lock().unwrap(),
        vec![(true, input_method::Purpose::Normal)]
    );
}

#[test]
fn platform_clipboard_meta_hooks_drive_clipboard_kind_without_eager_reads() {
    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    let (_dir, mut app) = boot_app_with_text("# Heading\n\nBody paragraph.");
    let pane = app.workspace.focused_pane;
    assert_eq!(app.clipboard_kind(), FolioClipboardKind::Empty);

    // 1. Mobile/web external clipboard change sets ExternalUnknown (inline Paste shown, Paste
    //    blocks below hidden) without reading OS clipboard text.
    deliver_clipboard_meta_changed(true, true);
    let _ = app.update(Message::Worker(WorkerEvent::PlatformClipboardMetaChanged {
        has_text: true,
        external_changed: true,
    }));
    assert_eq!(app.clipboard_kind(), FolioClipboardKind::ExternalUnknown);
    assert!(app.clipboard_kind().shows_inline_paste());
    assert!(!app.clipboard_kind().shows_paste_blocks_below());

    // InsertPicker offers deferred "Paste clipboard as blocks" when ExternalUnknown.
    let _ = app.update(Message::OpenInsertPicker(pane, 2, 120.0, 200.0));
    assert!(sim_has_id(&app, Size::new(390.0, 844.0), INSERT_PICKER_PASTE_BUTTON_ID));
    assert!(sim_has_text(&app, Size::new(390.0, 844.0), "Paste clipboard as blocks"));
    let _ = app.update(Message::DismissOverlay);

    // 2. Copying a block sets Blocks { count: 1 }; unchanged platform meta (true, false) preserves it!
    let _ = app.update(Message::BlockMenuCopy(pane, 0));
    assert_eq!(app.clipboard_kind(), FolioClipboardKind::Blocks { count: 1 });
    let _ = app.update(Message::Worker(WorkerEvent::PlatformClipboardMetaChanged {
        has_text: true,
        external_changed: false,
    }));
    assert_eq!(app.clipboard_kind(), FolioClipboardKind::Blocks { count: 1 });

    // 3. Clearing clipboard externally (false, true) resets to Empty.
    let _ = app.update(Message::Worker(WorkerEvent::PlatformClipboardMetaChanged {
        has_text: false,
        external_changed: true,
    }));
    assert_eq!(app.clipboard_kind(), FolioClipboardKind::Empty);
}

#[test]
fn platform_undo_redo_events_execute_when_editor_active_block_on_modal_and_sync_host_state() {
    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    let host = Arc::new(RecordingHostCallbacks::default());
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);

    let (_dir, mut app) = boot_app_with_text("Start");
    attach_host_worker_sender(app.worker_event_sender());
    app.sync_platform_shell_state();

    assert_eq!(platform_undo_state(), (false, false));

    // Make two distinct edits (split by a move/non-coalescing edit or separate paragraphs).
    let pane = app.workspace.focused_pane;
    let _ = app.update(Message::InsertBlockType(pane, 1, BlockType::Text));
    let _ = app.update(Message::InsertBlockType(pane, 2, BlockType::Quote));
    assert_eq!(platform_undo_state(), (true, false));
    assert_eq!(
        host.undo_states.lock().unwrap().last().copied(),
        Some((true, false))
    );
    let len_after_edits = host.undo_states.lock().unwrap().len();
    // Re-syncing identical state must not emit a duplicate host callback.
    app.sync_platform_shell_state();
    assert_eq!(host.undo_states.lock().unwrap().len(), len_after_edits);

    let after_two_edits = app.inspect_ui_state().active_doc_blocks.clone();
    assert_eq!(after_two_edits.len(), 3);
    app.flush_background_workers_sync();
    let _ = app.drain_worker_events_sync();

    // Consecutive PlatformUndo requests must stay discrete (not coalesced away).
    deliver_undo_request();
    deliver_undo_request();
    let drained = app.drain_worker_events_sync();
    assert_eq!(drained, 2, "both PlatformUndo events must stay discrete");
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 1);
    assert_eq!(platform_undo_state(), (false, true));
    assert_eq!(
        host.undo_states.lock().unwrap().last().copied(),
        Some((false, true))
    );

    app.flush_background_workers_sync();
    let _ = app.drain_worker_events_sync();
    // Consecutive PlatformRedo requests must also stay discrete.
    deliver_redo_request();
    deliver_redo_request();
    let drained = app.drain_worker_events_sync();
    assert_eq!(drained, 2, "both PlatformRedo events must stay discrete");
    assert_eq!(app.inspect_ui_state().active_doc_blocks, after_two_edits);
    assert_eq!(platform_undo_state(), (true, false));

    // Opening a modal suppresses host undo/redo availability and ignores delivered requests.
    let _ = app.update(Message::ToggleSettings);
    assert_eq!(platform_undo_state(), (false, false));
    assert_eq!(
        host.undo_states.lock().unwrap().last().copied(),
        Some((false, false))
    );
    deliver_undo_request();
    let _ = app.drain_worker_events_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        after_two_edits,
        "PlatformUndo must be ignored while a modal blocks editor keyboard"
    );

    // Closing the modal restores undo/redo availability and allows PlatformUndo again.
    let _ = app.update(Message::CloseSettings);
    assert_eq!(platform_undo_state(), (true, false));
    deliver_undo_request();
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 2);
    assert_eq!(platform_undo_state(), (true, true));
}

#[test]
fn live_system_appearance_bridge_tracks_os_flips_and_ignores_mode_none() {
    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    assert_eq!(
        SystemAppearance::from_iced_mode(iced::theme::Mode::Light),
        Some(SystemAppearance::Light)
    );
    assert_eq!(
        SystemAppearance::from_iced_mode(iced::theme::Mode::Dark),
        Some(SystemAppearance::Dark)
    );
    assert_eq!(
        SystemAppearance::from_iced_mode(iced::theme::Mode::None),
        None
    );
    assert!(!SystemAppearance::Light.is_dark());
    assert!(SystemAppearance::Dark.is_dark());

    let host = Arc::new(RecordingHostCallbacks::default());
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);
    set_current_system_appearance(SystemAppearance::Dark);
    assert_eq!(current_system_appearance(), SystemAppearance::Dark);

    let (_dir, mut app) = boot_app_with_text("Live theme");
    assert_eq!(app.settings.theme, ThemePreference::SystemDark);
    assert_eq!(app.system_appearance(), SystemAppearance::Dark);
    assert_eq!(app.active_theme(), PaperTheme::DarkInk);
    assert_eq!(
        host.themes.lock().unwrap().last().cloned(),
        Some(("#17181B".to_owned(), true))
    );
    assert_eq!(
        host.follows_system.lock().unwrap().last().copied(),
        Some(true)
    );

    attach_host_worker_sender(app.worker_event_sender());
    deliver_system_appearance(SystemAppearance::Light);
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.system_appearance(), SystemAppearance::Light);
    assert_eq!(app.active_theme(), PaperTheme::PaperLight);
    assert_eq!(host.themes.lock().unwrap().last().map(|(_, d)| *d), Some(false));
    assert_eq!(
        host.follows_system.lock().unwrap().last().copied(),
        Some(true)
    );

    let _ = app.update(Message::SelectTheme(ThemeChoice(ThemePreference::SystemOled)));
    deliver_system_appearance(SystemAppearance::Dark);
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.active_theme(), PaperTheme::OledBlack);
    assert_eq!(
        host.themes.lock().unwrap().last().cloned(),
        Some(("#000000".to_owned(), true))
    );
    assert_eq!(
        host.follows_system.lock().unwrap().last().copied(),
        Some(true)
    );

    let _ = app.update(Message::SelectTheme(ThemeChoice(ThemePreference::WarmSepia)));
    assert_eq!(
        host.follows_system.lock().unwrap().last().copied(),
        Some(false)
    );
    let theme_calls_before_fixed_flip = host.themes.lock().unwrap().len();
    deliver_system_appearance(SystemAppearance::Light);
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.active_theme(), PaperTheme::WarmSepia);
    assert_eq!(
        host.themes.lock().unwrap().len(),
        theme_calls_before_fixed_flip,
        "fixed theme must not emit redundant set_theme callbacks on OS appearance flips"
    );

    let coalesced = folio_ui::app::coalesce_worker_events(vec![
        WorkerEvent::PlatformSystemAppearanceChanged(SystemAppearance::Dark),
        WorkerEvent::PlatformSystemAppearanceChanged(SystemAppearance::Light),
        WorkerEvent::PlatformSystemAppearanceChanged(SystemAppearance::Dark),
    ]);
    assert_eq!(
        coalesced,
        vec![WorkerEvent::PlatformSystemAppearanceChanged(
            SystemAppearance::Dark
        )]
    );

    clear_host_callbacks();
    assert_eq!(current_system_appearance(), SystemAppearance::Light);
}

#[test]
fn firefox_sync_uses_native_auth_sheet_when_supported_and_completes_on_oauth_callback() {
    use folio_integrations::firefox_sync::{DEFAULT_FXA_REDIRECT_URI, SyncEndpoints};

    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    let host = Arc::new(RecordingHostCallbacks::default());
    host.auth_sheet_supported.store(true, Ordering::Release);
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);

    let (_dir, mut app) = boot_app_with_text("Draft");
    attach_host_worker_sender(app.worker_event_sender());
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Integrations));

    // When auth sheet is supported, StartFirefoxSyncSignIn opens the native auth sheet instead of open_url.
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    let sheet_reqs = host.auth_sheet_requests.lock().unwrap().clone();
    assert_eq!(sheet_reqs.len(), 1);
    assert!(sheet_reqs[0]
        .0
        .starts_with(&SyncEndpoints::default().authorization_url));
    assert_eq!(sheet_reqs[0].1, DEFAULT_FXA_REDIRECT_URI);
    assert!(
        host.opened_urls.lock().unwrap().is_empty(),
        "open_url must not be called when the host provides an auth sheet"
    );
    assert!(app.has_pending_firefox_sync_auth());
    assert!(!app.is_firefox_sync_in_flight());
    assert!(app.firefox_sync_redirect_input().is_empty());
    assert_eq!(
        app.inspect_ui_state().status_toast,
        "Sign in to Mozilla Accounts to connect Firefox Sync."
    );

    // Blank/whitespace callback URLs are dropped cleanly.
    app.flush_background_workers_sync();
    let _ = app.drain_worker_events_sync();
    deliver_oauth_callback_url("   \t\n ".into());
    assert_eq!(app.drain_worker_events_sync(), 0);
    assert!(app.has_pending_firefox_sync_auth());
    assert!(!app.is_firefox_sync_in_flight());

    // Unmatched callback URL leaves pending_fxa intact and does not start completion.
    deliver_oauth_callback_url("folio://unrelated/path?code=x".into());
    let _ = app.drain_worker_events_sync();
    assert!(app.has_pending_firefox_sync_auth());
    assert!(!app.is_firefox_sync_in_flight());
    assert!(app.firefox_sync_redirect_input().is_empty());

    // Matching callback URL populates fxa_redirect_input and automatically starts completion.
    let matching_cb = format!("{DEFAULT_FXA_REDIRECT_URI}?code=fxa-code-1&state=fxa-state-1");
    deliver_oauth_callback_url(matching_cb.clone());
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.firefox_sync_redirect_input(), matching_cb);
    assert!(app.is_firefox_sync_in_flight());

    // A second matching callback delivered while in flight does not overwrite the active input.
    let second_cb = format!("{DEFAULT_FXA_REDIRECT_URI}?code=fxa-code-2&state=fxa-state-2");
    deliver_oauth_callback_url(second_cb);
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.firefox_sync_redirect_input(), matching_cb);

    // Falling back when open_oauth_auth_sheet returns false uses open_url as on desktop.
    let _ = app.update(Message::CancelFirefoxSyncSignIn);
    let _ = app.update(Message::FirefoxSignInFinished(Err("cancelled".into())));
    host.auth_sheet_supported.store(false, Ordering::Release);
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    assert_eq!(host.opened_urls.lock().unwrap().len(), 1);
    assert!(
        app.inspect_ui_state()
            .status_toast
            .contains("Paste redirect URL in Settings")
    );
}

#[derive(Default)]
struct MockAtprotoOAuthState {
    stored_redirect_uri: Option<String>,
    stored_state: Option<String>,
    token_attempts: usize,
}

fn parse_form_pairs(body: &[u8]) -> std::collections::HashMap<String, String> {
    let fake_url = format!("http://dummy.local/?{}", String::from_utf8_lossy(body));
    reqwest::Url::parse(&fake_url)
        .map(|u| {
            u.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn mock_atproto_oauth_response(
    method: &str,
    path: &str,
    body: &[u8],
    base: &str,
    state: &Arc<Mutex<MockAtprotoOAuthState>>,
) -> (&'static str, serde_json::Value) {
    use folio_integrations::atproto::{
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI, DEFAULT_ATPROTO_OAUTH_SCOPE,
    };
    match (method, path) {
        ("GET", "/xrpc/com.atproto.identity.resolveHandle") => {
            ("200 OK", serde_json::json!({ "did": "did:plc:alice234" }))
        }
        ("GET", "/did:plc:alice234") => (
            "200 OK",
            serde_json::json!({
                "id": "did:plc:alice234",
                "alsoKnownAs": ["at://alice.example.test"],
                "service": [{
                    "id": "#atproto_pds",
                    "type": "AtprotoPersonalDataServer",
                    "serviceEndpoint": format!("{base}/pds")
                }]
            }),
        ),
        ("GET", "/pds/.well-known/oauth-protected-resource") => (
            "200 OK",
            serde_json::json!({
                "resource": format!("{base}/pds"),
                "authorization_servers": [format!("{base}/auth")]
            }),
        ),
        ("GET", "/auth/.well-known/oauth-authorization-server") => (
            "200 OK",
            serde_json::json!({
                "issuer": format!("{base}/auth"),
                "authorization_endpoint": format!("{base}/auth/authorize"),
                "token_endpoint": format!("{base}/auth/token"),
                "pushed_authorization_request_endpoint": format!("{base}/auth/par"),
                "revocation_endpoint": format!("{base}/auth/revoke")
            }),
        ),
        ("POST", "/auth/par") => {
            let form = parse_form_pairs(body);
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.stored_redirect_uri = form.get("redirect_uri").cloned();
            st.stored_state = form.get("state").cloned();
            (
                "201 Created",
                serde_json::json!({
                    "request_uri": "urn:ietf:params:oauth:request_uri:req-mobile-1",
                    "expires_in": 60
                }),
            )
        }
        ("POST", "/auth/token") => {
            let form = parse_form_pairs(body);
            assert_eq!(
                form.get("redirect_uri").map(String::as_str),
                Some(DEFAULT_ATPROTO_MOBILE_REDIRECT_URI)
            );
            assert_eq!(form.get("code").map(String::as_str), Some("oauth-code-1"));
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.token_attempts += 1;
            (
                "200 OK",
                serde_json::json!({
                    "access_token": "at-mobile-1",
                    "refresh_token": "rt-mobile-1",
                    "token_type": "DPoP",
                    "sub": "did:plc:alice234",
                    "scope": DEFAULT_ATPROTO_OAUTH_SCOPE,
                    "expires_in": 300
                }),
            )
        }
        ("GET", "/pds/xrpc/com.atproto.repo.listRecords") => {
            ("200 OK", serde_json::json!({ "records": [] }))
        }
        _ => ("404 Not Found", serde_json::json!({ "path": path })),
    }
}

async fn handle_mock_atproto_conn(
    mut stream: tokio::net::TcpStream,
    base: String,
    state: Arc<Mutex<MockAtprotoOAuthState>>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let Ok(n) = stream.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head.lines();
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let content_len = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let Ok(n) = stream.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = &buf[header_end..buf.len().min(header_end + content_len)];
    let path = reqwest::Url::parse(&format!("{base}{target}"))
        .map(|u| u.path().to_owned())
        .unwrap_or_default();
    let (status, json_body) = mock_atproto_oauth_response(&method, &path, body, &base, &state);
    let payload = json_body.to_string();
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
}

async fn spawn_mock_atproto_oauth_server() -> (
    String,
    Arc<Mutex<MockAtprotoOAuthState>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock ATProto AS");
    let base = format!("http://{}", listener.local_addr().expect("local addr"));
    let state = Arc::new(Mutex::new(MockAtprotoOAuthState::default()));
    let srv_base = base.clone();
    let srv_state = Arc::clone(&state);
    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(handle_mock_atproto_conn(
                stream,
                srv_base.clone(),
                Arc::clone(&srv_state),
            ));
        }
    });
    (base, state, handle)
}

fn build_atproto_callback_url(base_iss: &str, state: &str) -> String {
    use folio_integrations::atproto::DEFAULT_ATPROTO_MOBILE_REDIRECT_URI;
    let mut url =
        reqwest::Url::parse(DEFAULT_ATPROTO_MOBILE_REDIRECT_URI).expect("mobile redirect URI");
    url.query_pairs_mut()
        .append_pair("code", "oauth-code-1")
        .append_pair("state", state)
        .append_pair("iss", &format!("{base_iss}/auth"));
    url.into()
}

#[test]
fn atproto_mobile_deep_link_oauth_opens_browser_completes_on_callback_and_ignores_stale_or_unmatched()
{
    use folio_integrations::EndpointPolicy;
    use folio_integrations::atproto::{
        AtprotoAccountSession, AtprotoClientConfig, AtprotoCredentials, DEFAULT_ATPROTO_CLIENT_ID,
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI, DEFAULT_ATPROTO_OAUTH_SCOPE,
    };

    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;
    let host = Arc::new(RecordingHostCallbacks::default());
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    rt.block_on(async {
        let (base, mock_state, server) = spawn_mock_atproto_oauth_server().await;
        let (_dir, mut app) = boot_app_with_text("Draft");
        attach_host_worker_sender(app.worker_event_sender());
        app.set_mobile_oauth_deep_link_supported_for_tests(Some(true));
        app.set_atproto_client_config_for_tests(Some(AtprotoClientConfig {
            client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
            scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
            plc_directory_url: base.clone(),
            public_api_url: base.clone(),
            endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
        }));

        // Start mobile deep-link ATProto OAuth flow.
        let _ = app.update(Message::OpenSettingsTab(SettingsTab::Integrations));
        let _ = app.update(Message::Integrations(IntegrationsAction::OpenAtprotoSignIn));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::AtprotoHandleChanged("alice.example.test".into()),
        ));
        app.drive_atproto_deep_link_start_async().await;

        let opened = host.opened_urls.lock().unwrap().clone();
        assert_eq!(opened.len(), 1);
        assert!(opened[0].starts_with(&format!("{base}/auth/authorize?")));
        assert!(opened[0].contains("urn%3Aietf%3Aparams%3Aoauth%3Arequest_uri%3Areq-mobile-1"));
        let (stored_redirect, first_state) = {
            let st = mock_state.lock().unwrap();
            (st.stored_redirect_uri.clone(), st.stored_state.clone())
        };
        assert_eq!(
            stored_redirect.as_deref(),
            Some(DEFAULT_ATPROTO_MOBILE_REDIRECT_URI)
        );
        let first_state = first_state.expect("PAR stored state");
        assert!(app.has_pending_atproto_deep_link());
        assert!(app.is_atproto_auth_in_flight());
        assert_eq!(
            app.atproto_signin_message(),
            Some("Complete sign-in in your browser. Folio will finish automatically.")
        );
        app.check_internal_invariants();

        // Unrelated, double-slash, and blank callbacks must not consume or cancel pending auth.
        app.flush_background_workers_sync();
        let _ = app.drain_worker_events_sync();
        deliver_oauth_callback_url("  ".into());
        assert_eq!(app.drain_worker_events_sync(), 0);
        deliver_oauth_callback_url("folio://unrelated?code=x".into());
        deliver_oauth_callback_url(format!(
            "io.github.alexispurslane://oauth/callback?code=oauth-code-1&state={first_state}"
        ));
        let _ = app.drain_worker_events_sync();
        assert!(app.has_pending_atproto_deep_link());
        assert_eq!(mock_state.lock().unwrap().token_attempts, 0);

        // Canceling clears pending_deep_link_oauth so a late matching callback is ignored.
        let late_cb = build_atproto_callback_url(&base, &first_state);
        let _ = app.update(Message::Integrations(
            IntegrationsAction::CancelAtprotoSignIn,
        ));
        assert!(!app.has_pending_atproto_deep_link());
        assert!(!app.is_atproto_auth_in_flight());
        deliver_oauth_callback_url(late_cb.clone());
        let _ = app.drain_worker_events_sync();
        assert!(!app.drive_atproto_deep_link_callback_async(late_cb).await);
        assert_eq!(mock_state.lock().unwrap().token_attempts, 0);
        assert!(app.atproto_session().is_none());

        // Switching to legacy mode also clears pending deep-link state and settles auth flight.
        app.drive_atproto_deep_link_start_async().await;
        let legacy_state = mock_state.lock().unwrap().stored_state.clone().unwrap();
        assert!(app.has_pending_atproto_deep_link());
        let _ = app.update(Message::Integrations(
            IntegrationsAction::ToggleAtprotoLegacyMode,
        ));
        assert!(!app.has_pending_atproto_deep_link());
        assert!(!app.is_atproto_auth_in_flight());
        assert!(
            !app.drive_atproto_deep_link_callback_async(build_atproto_callback_url(
                &base,
                &legacy_state
            ))
            .await
        );
        let _ = app.update(Message::Integrations(
            IntegrationsAction::ToggleAtprotoLegacyMode,
        ));

        // Real WorkerEvent::PlatformOAuthCallback consumes pending state and starts completion.
        app.drive_atproto_deep_link_start_async().await;
        let worker_state = mock_state.lock().unwrap().stored_state.clone().unwrap();
        deliver_oauth_callback_url(build_atproto_callback_url(&base, &worker_state));
        let _ = app.drain_worker_events_sync();
        assert!(!app.has_pending_atproto_deep_link());
        assert!(app.is_atproto_auth_in_flight());
        assert_eq!(
            app.atproto_signin_message(),
            Some("Completing ATProto sign-in…")
        );

        // Stale AtprotoDeepLinkPrepared seq is ignored; matching Err settles flight and shows error.
        let _ = app.update(Message::Integrations(
            IntegrationsAction::AtprotoDeepLinkPrepared {
                seq: 0,
                result: Err("stale error".into()),
            },
        ));
        assert!(app.is_atproto_auth_in_flight());
        assert_eq!(
            app.atproto_signin_message(),
            Some("Completing ATProto sign-in…")
        );
        let _ = app.update(Message::Integrations(
            IntegrationsAction::CancelAtprotoSignIn,
        ));

        // Full end-to-end completion persists an OAuth AtprotoAccountSession.
        app.drive_atproto_deep_link_start_async().await;
        let final_state = mock_state.lock().unwrap().stored_state.clone().unwrap();
        let final_cb = build_atproto_callback_url(&base, &final_state);
        assert!(app.drive_atproto_deep_link_callback_async(final_cb).await);
        let session = app.atproto_session().expect("authenticated ATProto session");
        assert_eq!(session.did, "did:plc:alice234");
        assert_eq!(session.handle, "alice.example.test");
        assert_eq!(session.pds_url, format!("{base}/pds"));
        assert!(matches!(session.credentials, AtprotoCredentials::OAuth(_)));
        assert!(!app.has_pending_atproto_deep_link());
        assert!(!app.is_atproto_auth_in_flight());
        let account_path = app.atproto_account_path().expect("atproto account path");
        assert!(account_path.exists());
        let reloaded = AtprotoAccountSession::load(account_path)
            .expect("reload persisted session")
            .expect("persisted session exists");
        assert_eq!(reloaded.did, "did:plc:alice234");
        app.check_internal_invariants();

        server.abort();
    });
}

fn arb_unmatched_callback_url() -> impl Strategy<Value = String> {
    prop_oneof![
        "[ \t\r\n]{1,6}".prop_map(|s| s),
        "[a-z]{3,8}".prop_map(|p| format!("folio://unrelated/{p}?code=x&state=y")),
        "[a-z]{3,8}".prop_map(|p| format!("io.github.alexispurslane://oauth/{p}?code=x&state=y")),
        "[a-z]{3,8}".prop_map(|p| format!("https://evil.example/{p}?code=x")),
        Just("https://accounts.firefox.com/oauth/success/other\u{0000}?code=x".to_owned()),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_oauth_callback_events_never_coalesce_and_ignore_unmatched_urls(
        urls in prop::collection::vec(arb_unmatched_callback_url(), 1..12),
        code in "[a-zA-Z0-9_-]{4,16}",
        state in "[a-zA-Z0-9_-]{4,16}",
    ) {
        use folio_integrations::firefox_sync::DEFAULT_FXA_REDIRECT_URI;

        let _lock = lock_global_platform_hooks();
        let _guard = HookCleanupGuard;

        // 1. coalesce_worker_events keeps every PlatformOAuthCallback in exact FIFO order.
        let mut raw = Vec::new();
        for u in &urls {
            raw.push(WorkerEvent::WritebackReady);
            raw.push(WorkerEvent::PlatformOAuthCallback(u.clone()));
            raw.push(WorkerEvent::PlatformOAuthCallback(u.clone()));
        }
        let coalesced = coalesce_worker_events(raw);
        let got_callbacks: Vec<String> = coalesced
            .into_iter()
            .filter_map(|ev| match ev {
                WorkerEvent::PlatformOAuthCallback(u) => Some(u),
                _ => None,
            })
            .collect();
        let expected_callbacks: Vec<String> =
            urls.iter().flat_map(|u| [u.clone(), u.clone()]).collect();
        prop_assert_eq!(got_callbacks, expected_callbacks);

        // 2. deliver_oauth_callback_url drops blank/whitespace-only strings and keeps non-blank verbatim.
        let (tx, rx) = folio_ui::app::worker_events::channel();
        attach_host_worker_sender(tx);
        for u in &urls {
            deliver_oauth_callback_url(u.clone());
        }
        let delivered: Vec<String> = rx
            .try_drain_coalesced()
            .into_iter()
            .filter_map(|ev| match ev {
                WorkerEvent::PlatformOAuthCallback(u) => Some(u),
                _ => None,
            })
            .collect();
        let expected_non_blank: Vec<String> = urls
            .iter()
            .filter(|u| !u.trim().is_empty())
            .cloned()
            .collect();
        prop_assert_eq!(delivered, expected_non_blank);

        // 3. Unmatched callbacks leave pending_fxa intact; matching FxA callback completes automatically.
        let host = Arc::new(RecordingHostCallbacks::default());
        host.auth_sheet_supported.store(true, Ordering::Release);
        set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);
        let (_dir, mut app) = boot_app_with_text("Draft");
        attach_host_worker_sender(app.worker_event_sender());
        let _ = app.update(Message::StartFirefoxSyncSignIn);
        for u in &urls {
            deliver_oauth_callback_url(u.clone());
        }
        let _ = app.drain_worker_events_sync();
        prop_assert!(app.has_pending_firefox_sync_auth());
        prop_assert!(!app.is_firefox_sync_in_flight());
        prop_assert!(app.firefox_sync_redirect_input().is_empty());

        let matching = format!("{DEFAULT_FXA_REDIRECT_URI}?code={code}&state={state}");
        deliver_oauth_callback_url(matching.clone());
        let _ = app.drain_worker_events_sync();
        prop_assert_eq!(app.firefox_sync_redirect_input(), matching.as_str());
        prop_assert!(app.is_firefox_sync_in_flight());
    }
}

#[test]
fn regression_iced_wgpu_color_wgsl_avoids_f16_capability_and_decodes_ieee754_binary16() {
    let wgsl = include_str!("../../../patches/iced_wgpu/src/shader/color.wgsl");
    let code_only: String = wgsl
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code_only.contains("unpack2x16float"),
        "color.wgsl must not call unpack2x16float (breaks GPUs without SHADER_FLOAT16_IN_FLOAT32)"
    );
    assert!(code_only.contains("fn unpack_f16(h: u32) -> f32"));

    // Mirror the exact WGSL `unpack_f16` formula and check representative IEEE-754 binary16 values.
    let unpack_f16 = |h: u32| -> f32 {
        let sign = (h & 0x8000) << 16;
        let exp = (h >> 10) & 0x1F;
        let mant = h & 0x03FF;
        if exp == 0 {
            if mant == 0 {
                return f32::from_bits(sign);
            }
            let mag = (mant as f32) * 5.960_464_5e-8_f32;
            return if sign != 0 { -mag } else { mag };
        }
        if exp == 31 {
            return f32::from_bits(sign | 0x7F80_0000 | (mant << 13));
        }
        let f32_exp = (exp + 112) << 23;
        f32::from_bits(sign | f32_exp | (mant << 13))
    };

    assert_eq!(unpack_f16(0x0000).to_bits(), 0.0_f32.to_bits());
    assert_eq!(unpack_f16(0x8000).to_bits(), (-0.0_f32).to_bits());
    assert_eq!(unpack_f16(0x3C00), 1.0_f32);
    assert_eq!(unpack_f16(0xBC00), -1.0_f32);
    assert_eq!(unpack_f16(0x3800), 0.5_f32);
    assert_eq!(unpack_f16(0x0001), 2.0_f32.powi(-24));
    assert_eq!(unpack_f16(0x03FF), 1023.0_f32 * 2.0_f32.powi(-24));
    assert_eq!(unpack_f16(0x7C00), f32::INFINITY);
    assert_eq!(unpack_f16(0xFC00), f32::NEG_INFINITY);
    assert!(unpack_f16(0x7E00).is_nan());
}

fn make_touch_event(
    id: u64,
    phase: iced_winit::winit::event::TouchPhase,
    x: f64,
    y: f64,
) -> iced_winit::winit::event::WindowEvent {
    use iced_winit::winit::dpi::PhysicalPosition;
    use iced_winit::winit::event::{DeviceId, Touch, WindowEvent};
    WindowEvent::Touch(Touch {
        device_id: DeviceId::dummy(),
        phase,
        location: PhysicalPosition::new(x, y),
        force: None,
        id,
    })
}

fn assert_pointer_state_touch_lifecycle() {
    use iced::Point;
    use iced_winit::PointerState;
    use iced_winit::core::mouse;
    use iced_winit::winit::dpi::PhysicalPosition;
    use iced_winit::winit::event::{DeviceId, TouchPhase, WindowEvent};

    let mut pointer = PointerState::new();
    let scale = 2.0_f32;
    assert_eq!(pointer.cursor(scale), mouse::Cursor::Unavailable);
    assert_eq!(pointer.take_post_dispatch_event(), None);

    pointer.update(&make_touch_event(1, TouchPhase::Started, 80.0, 120.0));
    assert_eq!(
        pointer.cursor(scale),
        mouse::Cursor::Available(Point::new(40.0, 60.0))
    );
    assert_eq!(pointer.take_post_dispatch_event(), None);

    pointer.update(&make_touch_event(1, TouchPhase::Moved, 100.0, 140.0));
    assert_eq!(
        pointer.cursor(scale),
        mouse::Cursor::Available(Point::new(50.0, 70.0))
    );
    assert_eq!(pointer.take_post_dispatch_event(), None);

    // Ended keeps cursor available for click hit-testing during dispatch, then emits CursorLeft.
    pointer.update(&make_touch_event(1, TouchPhase::Ended, 104.0, 144.0));
    assert_eq!(
        pointer.cursor(scale),
        mouse::Cursor::Available(Point::new(52.0, 72.0))
    );
    assert_eq!(
        pointer.take_post_dispatch_event(),
        Some(CoreEvent::Mouse(mouse::Event::CursorLeft))
    );
    assert_eq!(pointer.cursor(scale), mouse::Cursor::Unavailable);
    assert_eq!(pointer.take_post_dispatch_event(), None);

    // Cancelled follows the same contract.
    pointer.update(&make_touch_event(2, TouchPhase::Started, 60.0, 60.0));
    pointer.update(&make_touch_event(2, TouchPhase::Cancelled, 64.0, 68.0));
    assert_eq!(
        pointer.cursor(scale),
        mouse::Cursor::Available(Point::new(32.0, 34.0))
    );
    assert_eq!(
        pointer.take_post_dispatch_event(),
        Some(CoreEvent::Mouse(mouse::Event::CursorLeft))
    );
    assert_eq!(pointer.cursor(scale), mouse::Cursor::Unavailable);

    // Multi-touch waits until the last active finger ends before clearing cursor.
    pointer.update(&make_touch_event(1, TouchPhase::Started, 20.0, 20.0));
    pointer.update(&make_touch_event(2, TouchPhase::Started, 60.0, 60.0));
    pointer.update(&make_touch_event(1, TouchPhase::Ended, 24.0, 24.0));
    assert_eq!(pointer.take_post_dispatch_event(), None);
    pointer.update(&make_touch_event(2, TouchPhase::Ended, 64.0, 64.0));
    assert_eq!(
        pointer.take_post_dispatch_event(),
        Some(CoreEvent::Mouse(mouse::Event::CursorLeft))
    );
    assert_eq!(pointer.cursor(scale), mouse::Cursor::Unavailable);

    // Hybrid pointer: CursorMoved after TouchEnded cancels the pending clear.
    pointer.update(&make_touch_event(3, TouchPhase::Started, 10.0, 10.0));
    pointer.update(&make_touch_event(3, TouchPhase::Ended, 10.0, 10.0));
    pointer.update(&WindowEvent::CursorMoved {
        device_id: DeviceId::dummy(),
        position: PhysicalPosition::new(200.0, 300.0),
    });
    assert_eq!(pointer.take_post_dispatch_event(), None);
    assert_eq!(
        pointer.cursor(scale),
        mouse::Cursor::Available(Point::new(100.0, 150.0))
    );

    // Focus loss preserves a desktop mouse cursor, but clears lingering active touches.
    pointer.update(&WindowEvent::Focused(false));
    assert_eq!(pointer.take_post_dispatch_event(), None);
    assert_eq!(
        pointer.cursor(scale),
        mouse::Cursor::Available(Point::new(100.0, 150.0))
    );
    pointer.update(&make_touch_event(4, TouchPhase::Started, 40.0, 40.0));
    pointer.update(&WindowEvent::Focused(false));
    assert_eq!(
        pointer.take_post_dispatch_event(),
        Some(CoreEvent::Mouse(mouse::Event::CursorLeft))
    );
    assert_eq!(pointer.cursor(scale), mouse::Cursor::Unavailable);
}

#[derive(Debug, Clone, PartialEq)]
enum TouchHoverMsg {
    Pressed,
    Toggled(bool),
}

struct TouchHoverHarness {
    renderer: iced_test::renderer::Renderer,
    clipboard: Clipboard,
    pointer: iced_winit::PointerState,
    cache: iced_winit::runtime::user_interface::Cache,
    btn_statuses: Arc<Mutex<Vec<iced::widget::button::Status>>>,
    chk_statuses: Arc<Mutex<Vec<iced::widget::checkbox::Status>>>,
    checked: bool,
    press_count: usize,
}

impl TouchHoverHarness {
    fn new() -> Self {
        use iced::{Font, Settings as IcedSettings};
        use iced_winit::core::renderer::Headless as _;

        let settings = IcedSettings::default();
        let renderer = iced_test::futures::futures::executor::block_on(
            iced_test::renderer::Renderer::new(
                Font::DEFAULT,
                settings.default_text_size,
                Some("tiny-skia"),
            ),
        )
        .expect("create tiny-skia renderer");
        Self {
            renderer,
            clipboard: Clipboard::unconnected(),
            pointer: iced_winit::PointerState::new(),
            cache: iced_winit::runtime::user_interface::Cache::default(),
            btn_statuses: Arc::new(Mutex::new(Vec::new())),
            chk_statuses: Arc::new(Mutex::new(Vec::new())),
            checked: false,
            press_count: 0,
        }
    }

    fn run_batch(
        &mut self,
        raw_events: &[iced_winit::winit::event::WindowEvent],
    ) -> Option<iced_winit::runtime::user_interface::State> {
        use iced::Element;
        use iced::widget::{button, checkbox, column};
        use iced_winit::conversion::window_event as convert_window_event;
        use iced_winit::core::{renderer as core_renderer, window as core_window};
        use iced_winit::runtime::UserInterface;
        use iced_winit::winit::keyboard::ModifiersState;

        let mut core_events = Vec::new();
        for ev in raw_events {
            self.pointer.update(ev);
            if let Some(ce) = convert_window_event(ev.clone(), 1.0, ModifiersState::default()) {
                core_events.push(ce);
            }
        }
        let btn_log = Arc::clone(&self.btn_statuses);
        let chk_log = Arc::clone(&self.chk_statuses);
        let view: Element<'static, TouchHoverMsg, iced::Theme, iced_test::renderer::Renderer> =
            column![
                button("Tap me")
                    .width(160)
                    .height(44)
                    .on_press(TouchHoverMsg::Pressed)
                    .style(move |theme: &iced::Theme, status| {
                        btn_log.lock().unwrap().push(status);
                        button::primary(theme, status)
                    }),
                checkbox(self.checked)
                    .label("Toggle me")
                    .size(24)
                    .on_toggle(TouchHoverMsg::Toggled)
                    .style(move |theme: &iced::Theme, status| {
                        chk_log.lock().unwrap().push(status);
                        checkbox::primary(theme, status)
                    }),
            ]
            .spacing(12)
            .into();

        let mut msgs = Vec::new();
        let mut ui = UserInterface::build(
            view,
            Size::new(320.0, 200.0),
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let _ = ui.update(
            &core_events,
            self.pointer.cursor(1.0),
            &mut self.renderer,
            &mut self.clipboard,
            &mut msgs,
        );
        let post_state = self.pointer.take_post_dispatch_event().map(|post_ev| {
            let (st, _) = ui.update(
                std::slice::from_ref(&post_ev),
                self.pointer.cursor(1.0),
                &mut self.renderer,
                &mut self.clipboard,
                &mut msgs,
            );
            st
        });
        let redraw =
            CoreEvent::Window(core_window::Event::RedrawRequested(std::time::Instant::now()));
        let _ = ui.update(
            std::slice::from_ref(&redraw),
            self.pointer.cursor(1.0),
            &mut self.renderer,
            &mut self.clipboard,
            &mut msgs,
        );
        ui.draw(
            &mut self.renderer,
            &iced::Theme::Light,
            &core_renderer::Style {
                text_color: iced::Color::BLACK,
            },
            self.pointer.cursor(1.0),
        );
        self.cache = ui.into_cache();
        for m in msgs {
            match m {
                TouchHoverMsg::Pressed => self.press_count += 1,
                TouchHoverMsg::Toggled(v) => self.checked = v,
            }
        }
        post_state
    }
}

#[test]
fn touch_end_and_cancel_preserve_cursor_for_dispatch_then_clear_hover() {
    use iced::widget::{button, checkbox};
    use iced_winit::winit::event::TouchPhase;

    assert_pointer_state_touch_lifecycle();

    let mut harness = TouchHoverHarness::new();
    // Tap the button at (40, 20): release fires Pressed and leaves status Active, not Hovered.
    let _ = harness.run_batch(&[make_touch_event(10, TouchPhase::Started, 40.0, 20.0)]);
    let _ = harness.run_batch(&[make_touch_event(10, TouchPhase::Ended, 40.0, 20.0)]);
    assert_eq!(harness.press_count, 1, "button tap must still trigger on_press");
    assert_eq!(
        harness.btn_statuses.lock().unwrap().last().copied(),
        Some(button::Status::Active),
        "button must return to Active instead of staying Hovered after touch release"
    );

    // Tap the checkbox at (12, 68): toggles on press, post-dispatch CursorLeft clears hover on redraw.
    let _ = harness.run_batch(&[make_touch_event(11, TouchPhase::Started, 12.0, 68.0)]);
    let post_chk = harness.run_batch(&[make_touch_event(11, TouchPhase::Ended, 12.0, 68.0)]);
    assert!(harness.checked, "checkbox tap must toggle checked state");
    assert!(post_chk.is_some(), "checkbox release must emit post-dispatch CursorLeft");
    assert_eq!(
        harness.chk_statuses.lock().unwrap().last().copied(),
        Some(checkbox::Status::Active { is_checked: true }),
        "checkbox must return to Active instead of staying Hovered after touch release"
    );
}

#[test]
fn native_oauth_auth_sheet_cancel_resets_pending_fxa_unless_in_flight() {
    use folio_integrations::firefox_sync::{DEFAULT_FXA_REDIRECT_URI, SyncEndpoints};

    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    // 1. coalesce_worker_events keeps PlatformOAuthAuthSheetCancelled discrete in exact FIFO order.
    let coalesced = coalesce_worker_events(vec![
        WorkerEvent::WritebackReady,
        WorkerEvent::PlatformOAuthAuthSheetCancelled,
        WorkerEvent::PlatformOAuthCallback("folio://oauth/callback?code=1".into()),
        WorkerEvent::PlatformOAuthAuthSheetCancelled,
        WorkerEvent::WritebackReady,
    ]);
    assert_eq!(
        coalesced,
        vec![
            WorkerEvent::WritebackReady,
            WorkerEvent::PlatformOAuthAuthSheetCancelled,
            WorkerEvent::PlatformOAuthCallback("folio://oauth/callback?code=1".into()),
            WorkerEvent::PlatformOAuthAuthSheetCancelled,
        ]
    );

    // 2. Cancelling the native auth sheet resets pending_fxa, redirect input, and error cleanly.
    let host = Arc::new(RecordingHostCallbacks::default());
    host.auth_sheet_supported.store(true, Ordering::Release);
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);

    let viewport = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_text("Draft");
    attach_host_worker_sender(app.worker_event_sender());
    let _ = app.update(Message::WindowResized(viewport));
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Integrations));
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    assert_eq!(
        host.auth_sheet_requests.lock().unwrap().len(),
        1,
        "auth sheet must open for Firefox Sync sign-in"
    );
    assert!(
        host.auth_sheet_requests.lock().unwrap()[0]
            .0
            .starts_with(&SyncEndpoints::default().authorization_url)
    );
    let _ = app.update(Message::FxaRedirectInputChanged("partial".into()));
    let _ = app.update(Message::FirefoxSignInFinished(Err("stale error".into())));
    assert!(app.has_pending_firefox_sync_auth());
    assert!(!app.is_firefox_sync_in_flight());
    assert!(!sim_has_id(&app, viewport, SETTINGS_FIREFOX_SIGNIN_ID));
    assert!(sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));

    deliver_oauth_auth_sheet_cancelled();
    let _ = app.drain_worker_events_sync();
    assert!(!app.has_pending_firefox_sync_auth());
    assert!(app.firefox_sync_redirect_input().is_empty());
    assert!(
        app.inspect_ui_state().status_toast.is_empty(),
        "cancelling native auth sheet must clear stale sign-in status toast"
    );
    assert!(sim_has_id(&app, viewport, SETTINGS_FIREFOX_SIGNIN_ID));
    assert!(!sim_has_id(&app, viewport, SETTINGS_FIREFOX_STATUS_ID));
    app.check_internal_invariants();

    // 2b. Explicit Cancel button also clears the sign-in status toast.
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    assert!(!app.inspect_ui_state().status_toast.is_empty());
    let _ = app.update(Message::CancelFirefoxSyncSignIn);
    assert!(!app.has_pending_firefox_sync_auth());
    assert!(
        app.inspect_ui_state().status_toast.is_empty(),
        "explicit Cancel must clear stale sign-in status toast"
    );

    // 3. Cancel arriving after a matching callback started token exchange does NOT cancel it.
    let _ = app.update(Message::StartFirefoxSyncSignIn);
    let matching_cb = format!("{DEFAULT_FXA_REDIRECT_URI}?code=fxa-c1&state=fxa-s1");
    deliver_oauth_callback_url(matching_cb.clone());
    let _ = app.drain_worker_events_sync();
    assert!(app.has_pending_firefox_sync_auth());
    assert!(app.is_firefox_sync_in_flight());

    deliver_oauth_auth_sheet_cancelled();
    let _ = app.drain_worker_events_sync();
    assert!(app.has_pending_firefox_sync_auth());
    assert!(app.is_firefox_sync_in_flight());
    assert_eq!(app.firefox_sync_redirect_input(), matching_cb);
    assert_eq!(
        app.inspect_ui_state().status_toast,
        "Connecting Mozilla Accounts…"
    );
    app.check_internal_invariants();
}

fn eval_task_ime_state(
    app: &FolioApp,
    viewport: Size,
    task: iced::Task<Message>,
) -> iced_winit::core::InputMethod {
    use iced_test::futures::futures::StreamExt as _;
    use iced_winit::core::{mouse, window};
    use iced_winit::runtime::{Action, UserInterface, task as rt_task, user_interface};
    use std::time::Instant;

    let mut harness = HeadlessUiHarness::new(viewport);
    let mut ui = UserInterface::build(
        app.view(),
        viewport,
        user_interface::Cache::default(),
        &mut harness.renderer,
    );
    if let Some(mut stream) = rt_task::into_stream(task) {
        iced_test::futures::futures::executor::block_on(async {
            while let Some(action) = stream.next().await {
                if let Action::Widget(mut op) = action {
                    ui.operate(&harness.renderer, op.as_mut());
                }
            }
        });
    }
    let mut msgs = Vec::new();
    let (state, _) = ui.update(
        &[CoreEvent::Window(window::Event::RedrawRequested(
            Instant::now(),
        ))],
        mouse::Cursor::Unavailable,
        &mut harness.renderer,
        &mut harness.clipboard,
        &mut msgs,
    );
    match state {
        user_interface::State::Updated { input_method, .. } => input_method,
        user_interface::State::Outdated => panic!("expected updated UI state"),
    }
}

fn assert_mobile_overlay_cycles_keep_keyboard_closed(
    app: &mut FolioApp,
    ime: &RecordingImeBackend,
    pid: folio_ui::PaneId,
    phone_vp: Size,
) {
    let cycles: [(Message, Message); 5] = [
        (Message::ToggleSettings, Message::CloseSettings),
        (Message::ToggleFileMenu, Message::CloseFileMenu),
        (
            Message::Palette(folio_ui::PaletteMessage::Open),
            Message::DismissOverlay,
        ),
        (
            Message::BlockGripperPress(pid, 1, 100.0, 120.0),
            Message::DismissOverlay,
        ),
        (
            Message::OpenInsertPicker(pid, 1, 100.0, 120.0),
            Message::DismissOverlay,
        ),
    ];
    for (open_msg, close_msg) in cycles {
        let is_gripper = matches!(open_msg, Message::BlockGripperPress(..));
        let task = app.update(open_msg);
        let task = if is_gripper {
            app.update(Message::BlockDragRelease)
        } else {
            task
        };
        assert!(!app.is_editor_focused());
        assert_eq!(
            eval_task_ime_state(app, phone_vp, task),
            iced_winit::core::InputMethod::Disabled,
            "opening mobile overlay must leave every text input unfocused"
        );
        let _ = app.update(close_msg);
    }
    assert_eq!(
        ime.show_keyboard_requests.load(Ordering::SeqCst),
        0,
        "no overlay or panel open/close cycle may auto-request the soft keyboard"
    );
}

#[test]
fn opening_panels_and_drawers_on_mobile_never_auto_opens_soft_keyboard_and_blurs_editor() {
    let _guard = lock_global_platform_hooks();
    let _cleanup = HookCleanupGuard;

    let ime = Arc::new(RecordingImeBackend::default());
    set_ime_backend(Arc::clone(&ime) as Arc<dyn PlatformImeBackend>);
    assert!(uses_virtual_ime());

    let (_dir, mut app) = boot_app_with_text("# Title\n\nParagraph for mobile IME testing.");
    let phone_vp = Size::new(411.0, 914.0);
    let _ = app.update(Message::WindowResized(phone_vp));
    let _ = app.pump_focused_pane_frame(phone_vp.width, phone_vp.height);
    let pid = app.workspace.focused_pane;

    // 1. Explicitly tapping manuscript prose DOES summon the soft keyboard.
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: 80.0,
        local_y: 80.0,
        viewport_width: phone_vp.width,
        tap_streak: 1,
    }));
    assert_eq!(
        ime.show_keyboard_requests.swap(0, Ordering::SeqCst),
        1,
        "explicitly tapping prose must request the soft keyboard"
    );
    assert!(app.is_editor_focused());

    // 2. Opening Left overlay panels (Outline, Search, Spelling) must NEVER auto-focus inputs
    //    or summon the soft keyboard, and must blur the hidden editor behind the overlay scrim.
    let task = app.update(Message::ToggleOutline);
    assert!(app.has_open_overlay_sidebar());
    assert!(!app.is_editor_focused());
    assert_eq!(app.platform_surrounding_text(), None);
    assert_eq!(
        eval_task_ime_state(&app, phone_vp, task),
        iced_winit::core::InputMethod::Disabled
    );
    for drawer in [LeftDrawer::Search, LeftDrawer::Spelling, LeftDrawer::Outline] {
        let t = app.update(Message::SelectLeftDrawer(drawer));
        assert!(!app.is_editor_focused());
        assert_eq!(
            eval_task_ime_state(&app, phone_vp, t),
            iced_winit::core::InputMethod::Disabled,
            "mobile left drawer {drawer:?} must not auto-focus any text input"
        );
    }
    let _ = app.update(Message::ToggleOutline);
    assert!(!app.has_open_overlay_sidebar());
    assert!(app.is_editor_focused());

    // 3. Opening Right overlay panels (Citations, Library, Entities) behaves identically.
    let t = app.update(Message::ToggleRightPanel);
    assert!(app.has_open_overlay_sidebar());
    assert!(!app.is_editor_focused());
    assert_eq!(
        eval_task_ime_state(&app, phone_vp, t),
        iced_winit::core::InputMethod::Disabled
    );
    for drawer in [
        RightDrawer::AllBookmarks,
        RightDrawer::Entities,
        RightDrawer::DocumentCitations,
    ] {
        let dt = app.update(Message::SelectRightDrawer(drawer));
        assert!(!app.is_editor_focused());
        assert_eq!(
            eval_task_ime_state(&app, phone_vp, dt),
            iced_winit::core::InputMethod::Disabled,
            "mobile right drawer {drawer:?} must not auto-focus any text input"
        );
    }
    let _ = app.update(Message::DismissOverlaySidebars);
    assert!(!app.has_open_overlay_sidebar());
    assert!(app.is_editor_focused());

    // 4. Opening Settings, File Menu, Command Palette, BlockMenu, and InsertPicker on mobile
    //    must leave every text input unfocused and never summon the soft keyboard either.
    assert_mobile_overlay_cycles_keep_keyboard_closed(&mut app, &ime, pid, phone_vp);
}

#[test]
fn vsync_pacer_falls_back_to_immediate_without_host_and_resets_cleanly_across_suspend() {
    use iced_winit::vsync::{VsyncPacer, VsyncRequestAction};
    use std::time::{Duration, Instant};

    let mut pacer = VsyncPacer::new();
    let t0 = Instant::now();

    // Without a host VSync backend (desktop/web), every request schedules immediately.
    assert_eq!(pacer.request_redraw(false), VsyncRequestAction::Immediate);
    assert_eq!(pacer.request_redraw(false), VsyncRequestAction::Immediate);
    assert_eq!(pacer.take_frame_instant(t0), t0);

    // With a host VSync backend (Android), bursts coalesce to one ArmHost until the tick fires.
    assert_eq!(pacer.request_redraw(true), VsyncRequestAction::ArmHost);
    assert_eq!(pacer.request_redraw(true), VsyncRequestAction::Coalesced);
    assert_eq!(pacer.request_redraw(true), VsyncRequestAction::Coalesced);

    // A suspend/resume reset clears the armed flag so the next request re-arms cleanly.
    pacer.on_lifecycle_reset();
    assert_eq!(pacer.request_redraw(true), VsyncRequestAction::ArmHost);

    // Delivering two consecutive 120 Hz hardware VSync ticks (8_333_333 ns apart) yields exact
    // jitter-free frame deltas even when wall-clock wake latency varies by several milliseconds.
    let ns0 = 1_000_000_000_000_i64;
    let ns1 = ns0 + 8_333_333;
    assert!(pacer.on_vsync_tick(ns0, t0));
    let f0 = pacer.take_frame_instant(t0 + Duration::from_millis(3));
    assert_eq!(pacer.request_redraw(true), VsyncRequestAction::ArmHost);
    assert!(pacer.on_vsync_tick(ns1, t0 + Duration::from_millis(12)));
    let f1 = pacer.take_frame_instant(t0 + Duration::from_millis(15));
    assert_eq!(
        f1.saturating_duration_since(f0),
        Duration::from_nanos(8_333_333),
        "consecutive VSync ticks must preserve exact hardware cadence without wall-clock jitter"
    );
}

#[test]
fn wgpu_compositor_selects_triple_buffering_on_android_only() {
    use iced_wgpu::window::compositor::preferred_frame_latency;

    assert_eq!(preferred_frame_latency("android"), 2);
    assert_eq!(preferred_frame_latency("linux"), 1);
    assert_eq!(preferred_frame_latency("macos"), 1);
    assert_eq!(preferred_frame_latency("ios"), 1);
    assert_eq!(preferred_frame_latency("windows"), 1);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_vsync_pacer_coalesces_requests_and_emits_monotonic_jitter_free_instants(
        ops in prop::collection::vec((0u8..4u8, 4_000_000i64..25_000_000i64, 0u64..6u64), 1..48),
    ) {
        use iced_winit::vsync::{VsyncPacer, VsyncRequestAction};
        use std::time::{Duration, Instant};

        let mut pacer = VsyncPacer::new();
        let base_wall = Instant::now();
        let mut wall_ms = 0u64;
        let mut hw_nanos = 50_000_000_000_i64;
        let mut model_armed = false;
        let mut last_taken: Option<Instant> = None;
        let mut last_taken_hw: Option<i64> = None;

        for (kind, step_ns, wall_jitter_ms) in ops {
            match kind {
                0 => {
                    let act = pacer.request_redraw(true);
                    if model_armed {
                        prop_assert_eq!(act, VsyncRequestAction::Coalesced);
                    } else {
                        prop_assert_eq!(act, VsyncRequestAction::ArmHost);
                        model_armed = true;
                    }
                }
                1 => {
                    hw_nanos += step_ns;
                    wall_ms += (step_ns as u64 / 1_000_000) + wall_jitter_ms;
                    let wall_now = base_wall + Duration::from_millis(wall_ms);
                    prop_assert!(pacer.on_vsync_tick(hw_nanos, wall_now));
                    model_armed = false;
                    let frame_inst = pacer.take_frame_instant(wall_now + Duration::from_millis(2));
                    if let (Some(prev_inst), Some(prev_hw)) = (last_taken, last_taken_hw) {
                        prop_assert!(frame_inst >= prev_inst, "frame Instant must be monotonic");
                        let expected_ns = (hw_nanos - prev_hw) as u64;
                        if expected_ns <= 200_000_000 {
                            prop_assert_eq!(
                                frame_inst.saturating_duration_since(prev_inst),
                                Duration::from_nanos(expected_ns),
                                "contiguous VSync frame delta must match exact hardware interval"
                            );
                        }
                    }
                    last_taken = Some(frame_inst);
                    last_taken_hw = Some(hw_nanos);
                }
                2 => {
                    pacer.on_lifecycle_reset();
                    model_armed = false;
                    last_taken_hw = None;
                }
                _ => {
                    prop_assert_eq!(pacer.request_redraw(false), VsyncRequestAction::Immediate);
                }
            }
        }
    }
}

fn setup_mobile_host_sandbox() -> (TempDir, MobileAppDirs, Arc<RecordingHostCallbacks>, FolioApp) {
    let sandbox = TempDir::new().expect("sandbox temp dir");
    let dirs = MobileAppDirs {
        config_dir: sandbox.path().join("config"),
        data_dir: sandbox.path().join("data"),
        cache_dir: sandbox.path().join("cache"),
        documents_dir: sandbox.path().join("documents"),
        bundled_font_dir: None,
        bundled_dict_dir: None,
    };
    set_mobile_app_dirs(dirs.clone());
    let host = Arc::new(RecordingHostCallbacks::default());
    host.save_to_host_uri_supported.store(true, Ordering::Release);
    set_host_callbacks(Arc::clone(&host) as Arc<dyn PlatformHostCallbacks>);
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: Vec::new(),
        settings_path: Some(dirs.config_dir.join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_motion_instant_mode(true);
    attach_host_worker_sender(app.worker_event_sender());
    (sandbox, dirs, host, app)
}

fn assert_host_uri_lifecycle(host: &RecordingHostCallbacks, app: &mut FolioApp) {
    let (doc_id, uri_2) = assert_host_uri_write_and_rebind(host, app);
    assert_host_uri_errors_and_fallbacks(host, app, doc_id, &uri_2);
}

fn assert_host_uri_write_and_rebind(
    host: &RecordingHostCallbacks,
    app: &mut FolioApp,
) -> (folio_ui::DocId, HostDocumentUri) {
    let (doc_id, ver_1) = assert_host_uri_initial_write(host, app);
    let uri_2 = assert_host_uri_fallback_and_rebind(host, app, doc_id, ver_1);
    (doc_id, uri_2)
}

fn assert_host_uri_initial_write(
    host: &RecordingHostCallbacks,
    app: &mut FolioApp,
) -> (folio_ui::DocId, u64) {
    let raw_uri_1 =
        "content://com.android.externalstorage.documents/document/primary%3ANotes%2Fessay.md";
    let uri_1 = HostDocumentUri::parse(raw_uri_1).expect("valid SAF URI 1");
    deliver_picked_file_with_uri(
        1,
        "essay.md".to_owned(),
        b"# Essay\n\nBody.".to_vec(),
        Some(raw_uri_1.to_owned()),
    );
    let _ = app.drain_worker_events_sync();

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    assert_eq!(app.documents[&doc_id].host_uri.as_ref(), Some(&uri_1));
    assert_eq!(
        app.inspect_ui_state().active_doc_title.as_deref(),
        Some("essay.md")
    );
    assert!(
        app.inspect_ui_state()
            .active_doc_path
            .as_deref()
            .is_some_and(|p| p.starts_with(default_documents_dir()))
    );

    // Edit and save: direct URI write-back must run without triggering Save As.
    app.insert_text_in_active_pane(" Edited.");
    let ver_1 = app.documents[&doc_id].doc.read(|d| d.version());
    let _ = app.update(Message::SaveActiveDocument);
    let uri_saves = host.uri_saves.lock().unwrap().clone();
    assert_eq!(uri_saves.len(), 1);
    assert_eq!(uri_saves[0].0.doc_id, doc_id.0);
    assert_eq!(uri_saves[0].0.doc_version, ver_1);
    assert_eq!(uri_saves[0].1, uri_1);
    assert!(String::from_utf8_lossy(&uri_saves[0].2).contains("Edited."));
    assert!(host.saved_files.lock().unwrap().is_empty());
    assert!(host.doc_save_as_files.lock().unwrap().is_empty());

    // Host reports Written -> clean state and toast.
    deliver_host_save_completed(
        doc_id.0,
        ver_1,
        HostSaveOutcome::Written {
            host_uri: None,
            display_name: None,
        },
    );
    let _ = app.drain_worker_events_sync();
    assert!(!app.documents[&doc_id].dirty);
    assert_eq!(
        app.active_doc_autosave_state(),
        folio_core::AutosaveState::Clean
    );
    assert_eq!(app.inspect_ui_state().status_toast, "Saved essay.md");
    app.check_internal_invariants();
    (doc_id, ver_1)
}

fn assert_host_uri_fallback_and_rebind(
    host: &RecordingHostCallbacks,
    app: &mut FolioApp,
    doc_id: folio_ui::DocId,
    ver_1: u64,
) -> HostDocumentUri {
    // Host reports FallbackToSaveAs -> seamlessly opens Save As picker for doc_id.
    deliver_host_save_completed(doc_id.0, ver_1, HostSaveOutcome::FallbackToSaveAs);
    let _ = app.drain_worker_events_sync();
    let save_as_after_fallback = host.doc_save_as_files.lock().unwrap().clone();
    assert_eq!(save_as_after_fallback.len(), 1);
    assert_eq!(save_as_after_fallback[0].0.doc_id, doc_id.0);
    assert_eq!(save_as_after_fallback[0].0.doc_version, ver_1);
    assert_eq!(save_as_after_fallback[0].1, "essay.md");
    assert!(save_as_after_fallback[0].2.contains("text/markdown"));
    assert!(String::from_utf8_lossy(&save_as_after_fallback[0].3).contains("Edited."));

    // Written with new URI + display_name rebinds future direct saves and updates title.
    let raw_uri_2 =
        "content://com.android.externalstorage.documents/document/primary%3AArchive%2Fessay-renamed.md";
    let uri_2 = HostDocumentUri::parse(raw_uri_2).expect("valid SAF URI 2");
    deliver_host_save_completed(
        doc_id.0,
        ver_1,
        HostSaveOutcome::Written {
            host_uri: Some(uri_2.clone()),
            display_name: Some("essay-renamed.md".to_owned()),
        },
    );
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.documents[&doc_id].host_uri.as_ref(), Some(&uri_2));
    assert_eq!(
        app.inspect_ui_state().active_doc_title.as_deref(),
        Some("essay-renamed.md")
    );
    assert_eq!(app.inspect_ui_state().status_toast, "Saved essay-renamed.md");

    app.insert_text_in_active_pane(" Second edit.");
    let _ = app.update(Message::SaveActiveDocument);
    let uri_saves = host.uri_saves.lock().unwrap().clone();
    assert_eq!(uri_saves.len(), 2);
    assert_eq!(uri_saves[1].1, uri_2);
    assert!(String::from_utf8_lossy(&uri_saves[1].2).contains("Second edit."));
    assert_eq!(
        app.inspect_ui_state().active_doc_title.as_deref(),
        Some("essay-renamed.md")
    );
    uri_2
}

fn assert_host_uri_errors_and_fallbacks(
    host: &RecordingHostCallbacks,
    app: &mut FolioApp,
    doc_id: folio_ui::DocId,
    uri_2: &HostDocumentUri,
) {
    // Failed marks doc dirty with error toast; Cancelled leaves state intact and clears toast.
    let ver_2 = app.documents[&doc_id].doc.read(|d| d.version());
    deliver_host_save_completed(
        doc_id.0,
        ver_2,
        HostSaveOutcome::Failed("permission revoked".to_owned()),
    );
    let _ = app.drain_worker_events_sync();
    assert!(app.documents[&doc_id].dirty);
    assert_eq!(
        app.inspect_ui_state().status_toast,
        "Save failed: permission revoked"
    );
    app.check_internal_invariants();

    deliver_host_save_completed(doc_id.0, ver_2, HostSaveOutcome::Cancelled);
    let _ = app.drain_worker_events_sync();
    assert!(app.documents[&doc_id].dirty);
    assert_eq!(app.documents[&doc_id].host_uri.as_ref(), Some(uri_2));
    assert_eq!(
        app.inspect_ui_state().active_doc_title.as_deref(),
        Some("essay-renamed.md")
    );
    assert!(app.inspect_ui_state().status_toast.is_empty());
    app.check_internal_invariants();

    // SaveAsActiveDocument always opens Save As picker even when host_uri is bound.
    let uri_save_count_before = host.uri_saves.lock().unwrap().len();
    let save_as_count_before = host.doc_save_as_files.lock().unwrap().len();
    let _ = app.update(Message::SaveAsActiveDocument);
    assert_eq!(host.uri_saves.lock().unwrap().len(), uri_save_count_before);
    assert_eq!(
        host.doc_save_as_files.lock().unwrap().len(),
        save_as_count_before + 1
    );

    // When host does not support direct URI write-back, Save falls back immediately to Save As.
    host.save_to_host_uri_supported.store(false, Ordering::Release);
    let _ = app.update(Message::SaveActiveDocument);
    assert_eq!(
        host.doc_save_as_files.lock().unwrap().len(),
        save_as_count_before + 2
    );
    host.save_to_host_uri_supported.store(true, Ordering::Release);
}

#[test]
fn platform_lifecycle_suspended_flushes_dirty_autosave_immediately_bypassing_debounce() {
    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    let (_dir, mut app) = boot_app_with_text("# Draft\n\nInitial line.");
    app.set_autosave_clock_ms(Some(1_000));
    attach_host_worker_sender(app.worker_event_sender());

    let doc_path = app.inspect_ui_state().active_doc_path.expect("doc path");
    let autosave_path = app
        .autosave_dir()
        .join(folio_core::autosave_filename_for_path(&doc_path));

    // Edit without advancing the 1 s debounce clock: autosave must still be pending and absent.
    app.insert_text_in_active_pane(" Suspend flush one.");
    assert!(matches!(
        app.active_doc_autosave_state(),
        folio_core::AutosaveState::DirtyPending { .. }
    ));
    assert!(!autosave_path.exists());

    // Direct suspend delivery flushes immediately and atomically writes the snapshot.
    deliver_lifecycle_suspended();
    let _ = app.drain_worker_events_sync();
    assert!(matches!(
        app.active_doc_autosave_state(),
        folio_core::AutosaveState::Autosaved { .. }
    ));
    assert!(autosave_path.exists());
    assert!(
        std::fs::read_to_string(&autosave_path)
            .expect("read autosave")
            .contains("Suspend flush one.")
    );
    app.check_internal_invariants();

    // winit Event::Suspended observer wired by attach_host_worker_sender also flushes immediately.
    app.insert_text_in_active_pane(" Via winit observer.");
    assert!(matches!(
        app.active_doc_autosave_state(),
        folio_core::AutosaveState::DirtyPending { .. }
    ));
    iced_winit::vsync::notify_lifecycle_suspended();
    let _ = app.drain_worker_events_sync();
    assert!(matches!(
        app.active_doc_autosave_state(),
        folio_core::AutosaveState::Autosaved { .. }
    ));
    assert!(
        std::fs::read_to_string(&autosave_path)
            .expect("read updated autosave")
            .contains("Via winit observer.")
    );

    // Repeating suspend when already autosaved or clean is idempotent and recreates no backup.
    deliver_lifecycle_suspended();
    let _ = app.drain_worker_events_sync();
    let _ = app.update(Message::SaveActiveDocument);
    assert_eq!(
        app.active_doc_autosave_state(),
        folio_core::AutosaveState::Clean
    );
    assert!(!autosave_path.exists());
    deliver_lifecycle_suspended();
    let _ = app.drain_worker_events_sync();
    assert_eq!(
        app.active_doc_autosave_state(),
        folio_core::AutosaveState::Clean
    );
    assert!(!autosave_path.exists());
    app.check_internal_invariants();
}

#[test]
fn host_document_uri_save_in_place_fallback_and_save_as_rebind() {
    let _lock = lock_global_platform_hooks();
    let _guard = HookCleanupGuard;

    let (_sandbox, dirs, host, mut app) = setup_mobile_host_sandbox();
    assert_host_uri_lifecycle(&host, &mut app);

    // Distinct external folders with the same leaf filename use distinct mirror paths.
    let uri_a = "content://com.android.externalstorage.documents/document/primary%3AFolderA%2Fnotes.md";
    let uri_b = "content://com.android.externalstorage.documents/document/primary%3AFolderB%2Fnotes.md";
    deliver_picked_file_with_uri(
        2,
        "notes.md".to_owned(),
        b"# Folder A\n\nAlpha.".to_vec(),
        Some(uri_a.to_owned()),
    );
    let _ = app.drain_worker_events_sync();
    let doc_a = app.inspect_ui_state().active_doc_id.expect("doc A");
    let path_a = app.inspect_ui_state().active_doc_path.expect("path A");
    assert!(path_a.starts_with(&dirs.documents_dir));

    deliver_picked_file_with_uri(
        3,
        "notes.md".to_owned(),
        b"# Folder B\n\nBeta.".to_vec(),
        Some(uri_b.to_owned()),
    );
    let _ = app.drain_worker_events_sync();
    let doc_b = app.inspect_ui_state().active_doc_id.expect("doc B");
    let path_b = app.inspect_ui_state().active_doc_path.expect("path B");
    assert_ne!(doc_a, doc_b);
    assert_ne!(path_a, path_b);
    assert!(std::fs::read_to_string(&path_a).expect("read A").contains("Alpha."));
    assert!(std::fs::read_to_string(&path_b).expect("read B").contains("Beta."));

    // Reopening uri_a switches back to doc_a without creating a duplicate tab.
    let doc_count_before = app.documents.len();
    deliver_picked_file_with_uri(
        4,
        "notes.md".to_owned(),
        b"# Folder A\n\nAlpha.".to_vec(),
        Some(uri_a.to_owned()),
    );
    let _ = app.drain_worker_events_sync();
    assert_eq!(app.documents.len(), doc_count_before);
    assert_eq!(app.inspect_ui_state().active_doc_id, Some(doc_a));

    // Internal document Save As -> Written with URI binds future Save calls to that URI.
    let _ = app.update(Message::NewTabInPane(app.workspace.focused_pane));
    let internal_id = app.inspect_ui_state().active_doc_id.expect("internal doc");
    assert!(app.documents[&internal_id].host_uri.is_none());
    let _ = app.update(Message::SaveAsActiveDocument);
    let internal_ver = app.documents[&internal_id].doc.read(|d| d.version());
    let raw_uri_3 = "content://com.android.externalstorage.documents/document/primary%3ABound%2Fcopy.md";
    let uri_3 = HostDocumentUri::parse(raw_uri_3).expect("valid SAF URI 3");
    deliver_host_save_completed(
        internal_id.0,
        internal_ver,
        HostSaveOutcome::Written {
            host_uri: Some(uri_3.clone()),
            display_name: Some("bound-copy.md".to_owned()),
        },
    );
    let _ = app.drain_worker_events_sync();
    let saves_before = host.uri_saves.lock().unwrap().len();
    let _ = app.update(Message::SaveActiveDocument);
    let saves_after = host.uri_saves.lock().unwrap().clone();
    assert_eq!(saves_after.len(), saves_before + 1);
    assert_eq!(saves_after.last().expect("last save").0.doc_id, internal_id.0);
    assert_eq!(saves_after.last().expect("last save").1, uri_3);
    app.check_internal_invariants();
}

fn is_rfc3986_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_host_document_uri_parse_rejects_blank_or_schemeless_and_trims_valid(
        arbitrary in "\\PC*",
        ws_lead in "[ \\t\\n\\r]{0,4}",
        ws_trail in "[ \\t\\n\\r]{0,4}",
        scheme in "[A-Za-z][A-Za-z0-9+.-]{0,12}",
        body in "[\\x20-\\x7E]{1,40}",
    ) {
        let parsed = HostDocumentUri::parse(&arbitrary);
        let trimmed = arbitrary.trim();
        if trimmed.is_empty() || !trimmed.contains(':') {
            prop_assert_eq!(parsed, None);
        } else if let Some(uri) = parsed {
            prop_assert_eq!(uri.as_str(), trimmed);
            prop_assert!(!uri.as_str().is_empty());
            prop_assert!(!uri.as_str().chars().any(char::is_control));
            let (s, rest) = uri.as_str().split_once(':').expect("scheme separator");
            prop_assert!(is_rfc3986_scheme(s));
            prop_assert!(!rest.is_empty());
            prop_assert_eq!(HostDocumentUri::parse(uri.as_str()), Some(uri));
        }

        let valid_body = body.trim_end();
        prop_assume!(!valid_body.is_empty());
        let wrapped = format!("{ws_lead}{scheme}:{valid_body}{ws_trail}");
        let expected_trimmed = wrapped.trim();
        let valid_parsed = HostDocumentUri::parse(&wrapped);
        prop_assert_eq!(
            valid_parsed.as_ref().map(HostDocumentUri::as_str),
            Some(expected_trimmed)
        );
    }
}
