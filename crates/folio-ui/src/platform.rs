//! Unified cross-platform boundary (`not(wasm32)` desktop & native mobile vs `wasm32` Web/PWA).
//!
//! Centralizes monotonic and wall-clock time, async sleep, background work execution, semantic
//! platform capabilities, `SafeInsets`, POSIX mobile sandbox directories, external URL opening,
//! theme background sync, host file pickers, and shared native IME/event bridges so the rest of
//! `folio-ui` stays free of scattered platform checks.

use crate::app::WorkerEvent;
use crate::theme::{PaperTheme, SystemAppearance};
use iced::{Point, Rectangle, Size};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc::UnboundedSender;

pub use folio_core::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Root virtual directory inside `WasmVfs` where opened and saved user documents live on `wasm32`.
pub const WASM_FILES_DIR: &str = "/folio/files";

/// Monotonic instant used for `FolioApp`'s autosave deadline clock.
///
/// Uses `tokio::time::Instant` on native targets so paused Tokio test runtimes drive
/// `FolioApp::subscription()` deterministically, and `folio_core::time::Instant` on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub type AutosaveInstant = tokio::time::Instant;

/// Monotonic instant used for `FolioApp`'s autosave deadline clock on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub type AutosaveInstant = Instant;

/// System bar, display cutout, and soft-keyboard safe-area insets in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SafeInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
    pub ime_bottom: f32,
}

impl SafeInsets {
    /// Returns `true` when every inset component is finite and `>= 0.0`.
    #[must_use]
    pub fn is_valid(self) -> bool {
        [self.top, self.right, self.bottom, self.left, self.ime_bottom]
            .into_iter()
            .all(|v| v.is_finite() && v >= 0.0)
    }

    /// Clamps every inset component to a finite non-negative value (`>= 0.0`).
    #[must_use]
    pub fn sanitized(self) -> Self {
        let clean = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        Self {
            top: clean(self.top),
            right: clean(self.right),
            bottom: clean(self.bottom),
            left: clean(self.left),
            ime_bottom: clean(self.ime_bottom),
        }
    }

    /// Returns the effective bottom inset reserving space for whichever is taller: the bottom
    /// system bar or the open soft keyboard (`bottom.max(ime_bottom)`).
    #[must_use]
    pub fn effective_bottom(self) -> f32 {
        let s = self.sanitized();
        s.bottom.max(s.ime_bottom)
    }

    /// Returns the total horizontal logical pixels reserved by left and right safe-area insets.
    #[must_use]
    pub fn horizontal_total(self) -> f32 {
        let s = self.sanitized();
        s.left + s.right
    }

    /// Returns the total vertical logical pixels reserved by top and effective bottom insets.
    #[must_use]
    pub fn vertical_total(self) -> f32 {
        let s = self.sanitized();
        s.top + s.bottom.max(s.ime_bottom)
    }

    /// Returns the usable window rectangle excluding top/side system bars, display cutouts, and
    /// whichever bottom inset is taller (`bottom` or `ime_bottom`).
    #[must_use]
    pub fn usable_viewport(self, window_size: Size) -> Rectangle {
        let s = self.sanitized();
        let w = window_size.width.max(1.0);
        let h = window_size.height.max(1.0);
        let left = s.left.min((w - 1.0).max(0.0));
        let top = s.top.min((h - 1.0).max(0.0));
        let right = s.right.min((w - left - 1.0).max(0.0));
        let bottom = s.effective_bottom().min((h - top - 1.0).max(0.0));
        Rectangle::new(
            Point::new(left, top),
            Size::new((w - left - right).max(1.0), (h - top - bottom).max(1.0)),
        )
    }
}

/// Explicit POSIX app-sandbox directories registered by Android and iOS native host shells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileAppDirs {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub documents_dir: PathBuf,
    pub bundled_font_dir: Option<PathBuf>,
    pub bundled_dict_dir: Option<PathBuf>,
}

/// Validated non-empty host document URI (RFC 3986 §3.1 scheme followed by `:`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostDocumentUri(String);

impl HostDocumentUri {
    /// Parses a raw host document URI, trimming outer whitespace and rejecting blank strings,
    /// control characters, empty schemes or bodies, and invalid RFC 3986 §3.1 schemes
    /// (`ALPHA *(ALPHA / DIGIT / "+" / "-" / ".") ":" <non-empty>`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return None;
        }
        let (scheme, rest) = trimmed.split_once(':')?;
        if scheme.is_empty() || rest.is_empty() {
            return None;
        }
        let mut scheme_bytes = scheme.bytes();
        let first = scheme_bytes.next()?;
        if !first.is_ascii_alphabetic()
            || !scheme_bytes
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return None;
        }
        Some(Self(trimmed.to_owned()))
    }

    /// Returns the normalized URI string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Closed outcome returned by host document save/write-back operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostSaveOutcome {
    Written {
        host_uri: Option<HostDocumentUri>,
        display_name: Option<String>,
    },
    FallbackToSaveAs,
    Cancelled,
    Failed(String),
}

/// Identifies the exact document and buffer version snapshot of an in-flight host save request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostDocSaveRef {
    pub doc_id: u64,
    pub doc_version: u64,
}

/// Host shell callbacks implemented by Android JNI (`android_shell`) and iOS ObjC (`ios_shell`).
pub trait PlatformHostCallbacks: Send + Sync {
    fn open_file_picker(&self, request_id: u64, accept: &str);
    fn save_file_bytes(&self, suggested_name: &str, mime_type: &str, bytes: &[u8]);
    /// Requests a Save As / export dialog associated with `save_ref`.
    fn save_file_bytes_for_doc(
        &self,
        _save_ref: HostDocSaveRef,
        suggested_name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) {
        self.save_file_bytes(suggested_name, mime_type, bytes);
    }
    /// Requests an asynchronous direct write-back to `uri` for `save_ref`. Returns `true` when
    /// the host accepted the async write-back, or `false` when direct URI write-back is
    /// unsupported.
    fn save_to_host_uri(
        &self,
        _save_ref: HostDocSaveRef,
        _uri: &HostDocumentUri,
        _bytes: &[u8],
    ) -> bool {
        false
    }
    fn set_theme(&self, hex_bg: &str, is_dark: bool);
    fn set_theme_follows_system(&self, _follows_system: bool) {}
    fn set_back_target(&self, has_target: bool);
    fn set_undo_state(&self, _can_undo: bool, _can_redo: bool) {}
    fn open_url(&self, url: &str);
    /// Opens a thin native auth-only modal browser sheet (`WebView` on Android, `WKWebView` on iOS)
    /// that intercepts navigation matching `redirect_prefix` and delivers the full callback URL via
    /// [`deliver_oauth_callback_url`]. Returns `false` when the host does not supply an auth sheet.
    fn open_oauth_auth_sheet(&self, _auth_url: &str, _redirect_prefix: &str) -> bool {
        false
    }
}

#[derive(Default)]
struct HostEventBridge {
    worker_tx: Option<UnboundedSender<WorkerEvent>>,
    pending: Vec<WorkerEvent>,
}

static MOBILE_APP_DIRS: OnceLock<Mutex<Option<MobileAppDirs>>> = OnceLock::new();
static HOST_CALLBACKS: OnceLock<Mutex<Option<Arc<dyn PlatformHostCallbacks>>>> = OnceLock::new();
static HAS_HOST_CALLBACKS: AtomicBool = AtomicBool::new(false);
static HAS_BACK_TARGET: AtomicBool = AtomicBool::new(false);
static SYSTEM_APPEARANCE_IS_DARK: AtomicBool = AtomicBool::new(false);
static CAN_UNDO: AtomicBool = AtomicBool::new(false);
static CAN_REDO: AtomicBool = AtomicBool::new(false);
static NEXT_FILE_PICK_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
static HOST_EVENT_BRIDGE: OnceLock<Mutex<HostEventBridge>> = OnceLock::new();
static CURRENT_SAFE_INSETS: OnceLock<Mutex<SafeInsets>> = OnceLock::new();

fn mobile_dirs_cell() -> &'static Mutex<Option<MobileAppDirs>> {
    MOBILE_APP_DIRS.get_or_init(|| Mutex::new(None))
}

fn host_callbacks_cell() -> &'static Mutex<Option<Arc<dyn PlatformHostCallbacks>>> {
    HOST_CALLBACKS.get_or_init(|| Mutex::new(None))
}

fn host_event_bridge() -> &'static Mutex<HostEventBridge> {
    HOST_EVENT_BRIDGE.get_or_init(|| Mutex::new(HostEventBridge::default()))
}

fn safe_insets_cell() -> &'static Mutex<SafeInsets> {
    CURRENT_SAFE_INSETS.get_or_init(|| Mutex::new(SafeInsets::default()))
}

/// Stores the latest sanitized OS safe-area and soft-keyboard insets for overlay positioning.
pub fn set_current_safe_insets(insets: SafeInsets) {
    if let Ok(mut guard) = safe_insets_cell().lock() {
        *guard = insets.sanitized();
    }
}

/// Returns the latest sanitized OS safe-area and soft-keyboard insets.
#[must_use]
pub fn current_safe_insets() -> SafeInsets {
    safe_insets_cell()
        .lock()
        .map(|g| *g)
        .unwrap_or_default()
}

fn active_host_callbacks() -> Option<Arc<dyn PlatformHostCallbacks>> {
    if !HAS_HOST_CALLBACKS.load(Ordering::Acquire) {
        return None;
    }
    host_callbacks_cell().lock().ok().and_then(|g| g.clone())
}

/// Registers POSIX app-sandbox directories supplied by a mobile host shell.
pub fn set_mobile_app_dirs(dirs: MobileAppDirs) {
    if let Ok(mut guard) = mobile_dirs_cell().lock() {
        *guard = Some(dirs);
    }
}

/// Clears any registered mobile app-sandbox directory overrides.
pub fn clear_mobile_app_dirs() {
    if let Ok(mut guard) = mobile_dirs_cell().lock() {
        *guard = None;
    }
}

/// Returns a clone of the registered mobile app-sandbox directories, if any.
#[must_use]
pub fn mobile_app_dirs() -> Option<MobileAppDirs> {
    mobile_dirs_cell().lock().ok().and_then(|g| g.clone())
}

/// Returns the bundled font directory registered by a mobile host shell, if any.
#[must_use]
pub fn mobile_bundled_font_dir() -> Option<PathBuf> {
    mobile_app_dirs().and_then(|d| d.bundled_font_dir)
}

/// Returns the bundled spellcheck dictionary directory registered by a mobile host shell, if any.
#[must_use]
pub fn mobile_bundled_dict_dir() -> Option<PathBuf> {
    mobile_app_dirs().and_then(|d| d.bundled_dict_dir)
}

/// Registers native mobile host callbacks for file pickers, theme bars, Back handling, and URLs.
pub fn set_host_callbacks(callbacks: Arc<dyn PlatformHostCallbacks>) {
    if let Ok(mut guard) = host_callbacks_cell().lock() {
        *guard = Some(callbacks);
        HAS_HOST_CALLBACKS.store(true, Ordering::Release);
    }
}

/// Clears registered native mobile host callbacks.
pub fn clear_host_callbacks() {
    if let Ok(mut guard) = host_callbacks_cell().lock() {
        *guard = None;
        HAS_HOST_CALLBACKS.store(false, Ordering::Release);
    }
    iced_winit::vsync::set_suspend_observer(None);
    CAN_UNDO.store(false, Ordering::Release);
    CAN_REDO.store(false, Ordering::Release);
    SYSTEM_APPEARANCE_IS_DARK.store(false, Ordering::Release);
    if let Ok(mut bridge) = host_event_bridge().lock() {
        bridge.worker_tx = None;
        bridge.pending.clear();
    }
}

/// Attaches the booted `FolioApp`'s `WorkerEvent` sender and flushes any host events received
/// before app boot finished (such as initial `SafeInsets` or launch intents).
pub fn attach_host_worker_sender(tx: UnboundedSender<WorkerEvent>) {
    iced_winit::vsync::set_suspend_observer(Some(Arc::new(deliver_lifecycle_suspended)));
    if let Ok(mut bridge) = host_event_bridge().lock() {
        for ev in bridge.pending.drain(..) {
            let _ = tx.send(ev);
        }
        bridge.worker_tx = Some(tx);
    }
}

/// Enqueues a host-shell `WorkerEvent` into the live `FolioApp` (or buffers it until boot finishes).
pub fn dispatch_host_worker_event(ev: WorkerEvent) {
    if let Ok(mut bridge) = host_event_bridge().lock() {
        if let Some(ref tx) = bridge.worker_tx {
            let _ = tx.send(ev);
        } else {
            bridge.pending.push(ev);
        }
    }
}

/// Delivers updated OS safe-area and soft-keyboard insets from Android/iOS into `FolioApp`.
pub fn deliver_safe_insets(insets: SafeInsets) {
    let clean = insets.sanitized();
    set_current_safe_insets(clean);
    dispatch_host_worker_event(WorkerEvent::PlatformSafeInsetsChanged(clean));
}

/// Delivers privacy-safe clipboard presence/change metadata from Android/iOS/Web into `FolioApp`
/// without reading clipboard text.
pub fn deliver_clipboard_meta_changed(has_text: bool, external_changed: bool) {
    dispatch_host_worker_event(WorkerEvent::PlatformClipboardMetaChanged {
        has_text,
        external_changed,
    });
}

/// Delivers a hardware/system Back press from Android into `FolioApp`, returning `true` when
/// Folio owns a dismissible overlay or sidebar drawer.
#[must_use]
pub fn deliver_back_pressed() -> bool {
    if !platform_has_back_target() {
        return false;
    }
    dispatch_host_worker_event(WorkerEvent::PlatformBackPressed);
    true
}

/// Notifies `FolioApp` that the host entered a background-suspend lifecycle state.
pub fn deliver_lifecycle_suspended() {
    dispatch_host_worker_event(WorkerEvent::PlatformLifecycleSuspended);
}

/// Delivers file bytes and an optional raw host document URI selected by the native Android/iOS
/// document picker into `FolioApp`.
pub fn deliver_picked_file_with_uri(
    _request_id: u64,
    name: String,
    bytes: Vec<u8>,
    raw_uri: Option<String>,
) {
    let host_uri = raw_uri.as_deref().and_then(HostDocumentUri::parse);
    dispatch_host_worker_event(WorkerEvent::ExternalBytesOpened {
        name,
        bytes,
        host_uri,
    });
}

/// Delivers file bytes selected by the native Android/iOS document picker into `FolioApp`.
pub fn deliver_picked_file(request_id: u64, name: String, bytes: Vec<u8>) {
    deliver_picked_file_with_uri(request_id, name, bytes, None);
}

/// Delivers external file bytes and an optional raw host document URI opened via OS intent /
/// "Open In" into `FolioApp`.
pub fn deliver_external_bytes_with_uri(name: String, bytes: Vec<u8>, raw_uri: Option<String>) {
    let host_uri = raw_uri.as_deref().and_then(HostDocumentUri::parse);
    dispatch_host_worker_event(WorkerEvent::ExternalBytesOpened {
        name,
        bytes,
        host_uri,
    });
}

/// Delivers external file bytes opened via OS intent / "Open In" into `FolioApp`.
pub fn deliver_external_bytes(name: String, bytes: Vec<u8>) {
    deliver_external_bytes_with_uri(name, bytes, None);
}

/// Delivers the completion outcome of an asynchronous host document save into `FolioApp`.
pub fn deliver_host_save_completed(doc_id: u64, doc_version: u64, outcome: HostSaveOutcome) {
    dispatch_host_worker_event(WorkerEvent::PlatformHostSaveCompleted {
        doc_id,
        doc_version,
        outcome,
    });
}

/// Delivers a host-shell Undo request (Android/iOS keyboard toolbar or shake) into `FolioApp`.
pub fn deliver_undo_request() {
    dispatch_host_worker_event(WorkerEvent::PlatformUndo);
}

/// Delivers a host-shell Redo request (Android/iOS keyboard toolbar) into `FolioApp`.
pub fn deliver_redo_request() {
    dispatch_host_worker_event(WorkerEvent::PlatformRedo);
}

/// Opens a native auth-only modal browser sheet on hosts that provide one.
#[must_use]
pub fn open_platform_oauth_auth_sheet(auth_url: &str, redirect_prefix: &str) -> bool {
    active_host_callbacks().is_some_and(|cb| cb.open_oauth_auth_sheet(auth_url, redirect_prefix))
}

/// Delivers an OAuth redirect callback URL from a native deep link or auth sheet into `FolioApp`.
pub fn deliver_oauth_callback_url(url: String) {
    if url.trim().is_empty() {
        return;
    }
    dispatch_host_worker_event(WorkerEvent::PlatformOAuthCallback(url));
}

/// Notifies `FolioApp` that the native OAuth auth sheet was cancelled or dismissed before a
/// redirect callback was delivered.
pub fn deliver_oauth_auth_sheet_cancelled() {
    dispatch_host_worker_event(WorkerEvent::PlatformOAuthAuthSheetCancelled);
}

/// Returns the current monotonic instant for the autosave deadline clock.
#[must_use]
pub fn autosave_instant_now() -> AutosaveInstant {
    AutosaveInstant::now()
}

/// Returns milliseconds elapsed since `epoch` on the autosave deadline clock.
#[must_use]
pub fn autosave_elapsed_ms(epoch: AutosaveInstant) -> u64 {
    AutosaveInstant::now()
        .duration_since(epoch)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

/// Sleeps asynchronously for `duration` using `tokio::time::sleep` on native targets and
/// `wasmtimer::tokio::sleep` on `wasm32`.
pub async fn sleep(duration: Duration) {
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(duration).await;

    #[cfg(target_arch = "wasm32")]
    wasmtimer::tokio::sleep(duration).await;
}

/// Returns `true` strictly when compiled for the WebAssembly browser/PWA target (`WasmVfs`).
#[must_use]
pub const fn is_web_platform() -> bool {
    cfg!(target_arch = "wasm32")
}

/// Returns `true` when the host OS or browser owns window chrome (edge-to-edge without desktop CSD).
#[must_use]
pub const fn uses_host_chrome() -> bool {
    cfg!(any(
        target_arch = "wasm32",
        target_os = "android",
        target_os = "ios"
    ))
}

/// Returns `true` when file open/save/export dialogs delegate to host shell callbacks instead of `rfd`.
#[must_use]
pub fn uses_host_file_picker() -> bool {
    cfg!(any(
        target_arch = "wasm32",
        target_os = "android",
        target_os = "ios"
    )) || HAS_HOST_CALLBACKS.load(Ordering::Acquire)
}

/// Returns `true` when local desktop browser bookmark SQLite profile watchers are supported.
#[must_use]
pub const fn supports_local_desktop_browser_watcher() -> bool {
    cfg!(not(any(
        target_arch = "wasm32",
        target_os = "android",
        target_os = "ios"
    )))
}

/// Returns `true` when the platform delivers OAuth callbacks via native mobile deep links.
#[must_use]
pub const fn supports_native_mobile_oauth_deep_link() -> bool {
    cfg!(any(target_os = "android", target_os = "ios"))
}

/// Returns `true` when background OS clipboard reads (on window focus or opening `InsertPicker`)
/// are safe without triggering OS paste-access privacy banners.
#[must_use]
pub const fn supports_silent_clipboard_probe() -> bool {
    cfg!(not(any(
        target_arch = "wasm32",
        target_os = "android",
        target_os = "ios"
    )))
}

/// Returns `true` when text entry uses a virtual/host IME bridge (`wasm32`, Android, iOS, or mock).
#[must_use]
pub fn uses_virtual_ime() -> bool {
    cfg!(any(
        target_arch = "wasm32",
        target_os = "android",
        target_os = "ios"
    )) || iced_winit::platform_ime::has_ime_backend()
}

/// Returns the CSS `#RRGGBB` paper background color and darkness flag derived directly from
/// `theme.palette()` so browser chrome and native Android/iOS status bars always match the canvas.
#[must_use]
pub fn theme_background_spec(theme: PaperTheme) -> (String, bool) {
    let palette = theme.palette();
    let to_u8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    let hex = format!(
        "#{:02X}{:02X}{:02X}",
        to_u8(palette.paper[0]),
        to_u8(palette.paper[1]),
        to_u8(palette.paper[2]),
    );
    (hex, palette.is_dark())
}

/// Stores the latest known OS or browser color-scheme appearance without emitting an event.
pub fn set_current_system_appearance(appearance: SystemAppearance) {
    SYSTEM_APPEARANCE_IS_DARK.store(appearance.is_dark(), Ordering::Release);
}

/// Returns the latest known OS or browser color-scheme appearance.
#[must_use]
pub fn current_system_appearance() -> SystemAppearance {
    if SYSTEM_APPEARANCE_IS_DARK.load(Ordering::Acquire) {
        SystemAppearance::Dark
    } else {
        SystemAppearance::Light
    }
}

/// Updates the stored OS color-scheme appearance and dispatches a host worker event into `FolioApp`.
pub fn deliver_system_appearance(appearance: SystemAppearance) {
    set_current_system_appearance(appearance);
    dispatch_host_worker_event(WorkerEvent::PlatformSystemAppearanceChanged(appearance));
}

/// Publishes the active theme background color, darkness flag, and system-following flag to the
/// host shell.
pub fn notify_platform_theme_pref(resolved: PaperTheme, follows_system: bool) {
    let (hex, is_dark) = theme_background_spec(resolved);
    if let Some(cb) = active_host_callbacks() {
        cb.set_theme(&hex, is_dark);
        cb.set_theme_follows_system(follows_system);
    }
    #[cfg(target_arch = "wasm32")]
    wasm_bridge::notify_theme_background(&hex, is_dark);
}

/// Publishes the active theme background color and darkness flag to the host shell.
pub fn notify_platform_theme(theme: PaperTheme) {
    notify_platform_theme_pref(theme, false);
}

/// Updates the host shell's synchronous Back-target mirror so Android's Back handler can decide
/// immediately whether Folio owns the Back gesture.
pub fn set_platform_has_back_target(has_target: bool) {
    HAS_BACK_TARGET.store(has_target, Ordering::Release);
    if let Some(cb) = active_host_callbacks() {
        cb.set_back_target(has_target);
    }
}

/// Reads the host shell's mirrored Back-target flag.
#[must_use]
pub fn platform_has_back_target() -> bool {
    HAS_BACK_TARGET.load(Ordering::Acquire)
}

/// Updates the host shell's mirrored `(can_undo, can_redo)` state, forwarding to the active
/// `PlatformHostCallbacks` only when availability changes.
pub fn set_platform_undo_state(can_undo: bool, can_redo: bool) {
    let prev_undo = CAN_UNDO.swap(can_undo, Ordering::AcqRel);
    let prev_redo = CAN_REDO.swap(can_redo, Ordering::AcqRel);
    if (prev_undo != can_undo || prev_redo != can_redo)
        && let Some(cb) = active_host_callbacks()
    {
        cb.set_undo_state(can_undo, can_redo);
    }
}

/// Reads the host shell's mirrored `(can_undo, can_redo)` flags.
#[must_use]
pub fn platform_undo_state() -> (bool, bool) {
    (
        CAN_UNDO.load(Ordering::Acquire),
        CAN_REDO.load(Ordering::Acquire),
    )
}

/// Sanitizes an arbitrary filename or path into a safe single-segment leaf filename.
#[must_use]
pub fn sanitize_leaf_filename(raw_name: &str) -> String {
    let tail = raw_name
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or("");
    let cleaned: String = tail
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "Untitled.md".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn host_mirror_subpath(raw_name: &str, uri: &HostDocumentUri) -> PathBuf {
    let hash = folio_core::sha256_hex(uri.as_str().as_bytes());
    let prefix = &hash[..12];
    Path::new(".mirrors")
        .join(prefix)
        .join(sanitize_leaf_filename(raw_name))
}

/// Sanitizes an arbitrary filename or path into a safe single-segment leaf path strictly under
/// [`WASM_FILES_DIR`] (`/folio/files/<name>`).
#[must_use]
pub fn wasm_vfs_document_path(raw_name: &str) -> PathBuf {
    Path::new(WASM_FILES_DIR).join(sanitize_leaf_filename(raw_name))
}

/// Returns a collision-free mirror path under [`WASM_FILES_DIR`] keyed by `uri` while keeping the
/// clean leaf filename intact.
#[must_use]
pub fn wasm_vfs_host_mirror_path(raw_name: &str, uri: &HostDocumentUri) -> PathBuf {
    Path::new(WASM_FILES_DIR).join(host_mirror_subpath(raw_name, uri))
}

/// Sanitizes an arbitrary filename or path into a safe single-segment leaf path strictly under
/// [`default_documents_dir()`] on native POSIX mobile sandboxes.
#[must_use]
pub fn mobile_document_path(raw_name: &str) -> PathBuf {
    default_documents_dir().join(sanitize_leaf_filename(raw_name))
}

/// Returns a collision-free mirror path under [`default_documents_dir()`] keyed by `uri` while
/// keeping the clean leaf filename intact.
#[must_use]
pub fn mobile_host_mirror_path(raw_name: &str, uri: &HostDocumentUri) -> PathBuf {
    default_documents_dir().join(host_mirror_subpath(raw_name, uri))
}

/// Resolves the platform configuration directory (`MobileAppDirs`, `dirs::config_dir`, or `/folio`).
#[must_use]
pub fn default_config_dir() -> Option<PathBuf> {
    if let Some(dirs) = mobile_app_dirs() {
        return Some(dirs.config_dir);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::config_dir().map(|d| d.join("folio"))
    }
    #[cfg(target_arch = "wasm32")]
    {
        Some(PathBuf::from("/folio"))
    }
}

/// Resolves the platform local-data directory (`MobileAppDirs`, `dirs::data_local_dir/folio`, or
/// `/folio/data`).
#[must_use]
pub fn default_data_dir() -> PathBuf {
    if let Some(dirs) = mobile_app_dirs() {
        return dirs.data_dir;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("folio")
    }
    #[cfg(target_arch = "wasm32")]
    {
        PathBuf::from("/folio/data")
    }
}

/// Resolves the platform cache directory (`MobileAppDirs`, `dirs::cache_dir/folio`, or
/// `/folio/cache`).
#[must_use]
pub fn default_cache_dir() -> PathBuf {
    if let Some(dirs) = mobile_app_dirs() {
        return dirs.cache_dir;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("folio")
    }
    #[cfg(target_arch = "wasm32")]
    {
        PathBuf::from("/folio/cache")
    }
}

/// Resolves the platform user documents directory (`MobileAppDirs`, desktop Documents/Folio, or
/// `/folio/files`).
#[must_use]
pub fn default_documents_dir() -> PathBuf {
    if let Some(dirs) = mobile_app_dirs() {
        return dirs.documents_dir;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::document_dir()
            .unwrap_or_else(default_data_dir)
            .join("Folio")
    }
    #[cfg(target_arch = "wasm32")]
    {
        PathBuf::from(WASM_FILES_DIR)
    }
}

/// Spawns a fire-and-forget background task on a named OS thread on native targets, or schedules
/// it on the microtask queue via `wasm_bindgen_futures::spawn_local` on `wasm32`.
pub fn spawn_bg_unit<F>(name: &str, f: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(f)
            .is_ok()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = name;
        wasm_bindgen_futures::spawn_local(async move {
            f();
        });
        true
    }
}

/// Spawns a fire-and-forget async future (`tokio::spawn` on native, `spawn_local` on `wasm32`).
pub fn spawn_async_task<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    #[cfg(not(target_arch = "wasm32"))]
    drop(tokio::spawn(fut));
    #[cfg(target_arch = "wasm32")]
    {
        wasm_bindgen_futures::spawn_local(fut);
    }
}

/// Yields the current thread on native targets (no-op on single-threaded `wasm32`).
pub fn yield_now() {
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::yield_now();
}

/// Sleeps briefly when polling in headless native test harnesses (no-op on `wasm32`).
pub fn spin_or_sleep_1ms(spins: &mut u32) {
    #[cfg(not(target_arch = "wasm32"))]
    if *spins < 64 {
        *spins += 1;
        std::thread::yield_now();
    } else {
        std::thread::sleep(Duration::from_millis(1));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = spins;
}

/// Runs a blocking closure on Tokio's blocking pool on native targets, or executes inline on `wasm32`.
pub async fn run_blocking<T, F>(f: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        tokio::task::spawn_blocking(f).await.ok()
    }
    #[cfg(target_arch = "wasm32")]
    {
        Some(f())
    }
}

/// Opens an external URL in the host browser (`PlatformHostCallbacks`, `open` / `xdg-open`, or
/// `window.open`).
pub fn open_url_in_browser(url: &str) {
    if let Some(cb) = active_host_callbacks() {
        cb.open_url(url);
        return;
    }

    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();

    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();

    #[cfg(target_arch = "wasm32")]
    if let Some(win) = web_sys::window() {
        let _ = win.open_with_url_and_target(url, "_blank");
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_arch = "wasm32")))]
    let _ = url;
}

/// Opens a local directory or file in the OS file manager on desktop platforms (no-op on mobile/web).
pub fn open_path_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();

    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = path;
}

/// Returns the current process ID on native targets, or `0` on `wasm32`.
#[must_use]
pub fn current_process_id() -> u32 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::process::id()
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

/// Returns the byte length of `path` on native or inside `WasmVfs` on `wasm32`.
#[must_use]
pub fn file_byte_len(path: &Path) -> Option<u64> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::metadata(path).ok().map(|m| m.len())
    }
    #[cfg(target_arch = "wasm32")]
    {
        folio_core::vfs::global_wasm_vfs()
            .read_bytes(path)
            .ok()
            .map(|b| b.len() as u64)
    }
}

/// Triggers the registered native mobile host file-open picker and returns its monotonic request ID.
pub fn trigger_host_file_open_picker(accept: &str) -> u64 {
    let request_id = NEXT_FILE_PICK_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    if let Some(cb) = active_host_callbacks() {
        cb.open_file_picker(request_id, accept);
    }
    request_id
}

/// Triggers the browser/mobile file open picker (`window.FolioPlatform.pickFileToOpen`) on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub async fn pick_file_to_open_async(accept: &str) -> Option<(String, Vec<u8>)> {
    wasm_bridge::pick_file_to_open(accept).await
}

/// Triggers host save/export byte transfer via `PlatformHostCallbacks` on native mobile or
/// `window.FolioPlatform.saveOrExportBytes` on `wasm32`.
pub fn trigger_save_or_export_bytes(suggested_name: String, mime_type: String, bytes: Vec<u8>) {
    if let Some(cb) = active_host_callbacks() {
        cb.save_file_bytes(&suggested_name, &mime_type, &bytes);
        return;
    }
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let _ = wasm_bridge::save_or_export_bytes(&suggested_name, &mime_type, &bytes).await;
    });
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (suggested_name, mime_type, bytes);
}

/// Attempts an asynchronous direct write-back to `uri` for `save_ref` through the active host
/// shell. Returns `true` when the host accepted the async write-back, or `false` when direct URI
/// write-back is unavailable and the caller should fall back to Save As.
#[must_use]
pub fn trigger_save_to_host_uri(
    save_ref: HostDocSaveRef,
    uri: &HostDocumentUri,
    bytes: &[u8],
) -> bool {
    active_host_callbacks().is_some_and(|cb| cb.save_to_host_uri(save_ref, uri, bytes))
}

/// Triggers host Save As / export byte transfer associated with `save_ref`.
pub fn trigger_save_or_export_bytes_for_doc(
    save_ref: HostDocSaveRef,
    suggested_name: String,
    mime_type: String,
    bytes: Vec<u8>,
) {
    if let Some(cb) = active_host_callbacks() {
        cb.save_file_bytes_for_doc(save_ref, &suggested_name, &mime_type, &bytes);
        return;
    }
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let _ = wasm_bridge::save_or_export_bytes(&suggested_name, &mime_type, &bytes).await;
    });
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (save_ref, suggested_name, mime_type, bytes);
}

/// Serializes the latest cached `SurroundingText` snapshot as JSON for synchronous UI-thread
/// queries (`getSurroundingText` on Android, `UITextInput` on iOS).
#[must_use]
pub fn surrounding_snapshot_json() -> String {
    match iced_winit::platform_ime::latest_surrounding_text() {
        Some(sur) => serde_json::json!({
            "active": true,
            "text": sur.text,
            "cursorUtf16": sur.cursor_utf16,
            "anchorUtf16": sur.anchor_utf16,
            "hasPrevBlock": sur.has_previous_block,
        })
        .to_string(),
        None => serde_json::json!({
            "active": false,
            "text": "",
            "cursorUtf16": 0,
            "anchorUtf16": 0,
            "hasPrevBlock": false,
        })
        .to_string(),
    }
}

/// Encodes an Iced IME purpose as a small integer (`0 = Normal, 1 = Secure, 2 = Terminal`) for
/// Android JNI and iOS C FFI callbacks.
#[must_use]
pub const fn ime_purpose_code(purpose: iced_winit::core::input_method::Purpose) -> i32 {
    use iced_winit::core::input_method::Purpose;
    match purpose {
        Purpose::Normal => 0,
        Purpose::Secure => 1,
        Purpose::Terminal => 2,
    }
}

/// Thread-safe cached IME visibility, purpose, and caret rectangle shared by Android and iOS
/// host shells so `set_ime_enabled` and `set_cursor_rect` forward complete state atomically.
#[derive(Debug, Clone, Copy)]
pub struct NativeImeUiSnapshot {
    pub enabled: bool,
    pub purpose: i32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Default for NativeImeUiSnapshot {
    fn default() -> Self {
        Self {
            enabled: false,
            purpose: 0,
            x: 0.0,
            y: 0.0,
            width: 2.0,
            height: 20.0,
        }
    }
}

/// Updates `state`'s IME visibility and purpose under its lock and returns the new snapshot.
pub fn update_native_ime_enabled(
    state: &Mutex<NativeImeUiSnapshot>,
    enabled: bool,
    purpose: iced_winit::core::input_method::Purpose,
) -> NativeImeUiSnapshot {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    guard.enabled = enabled;
    guard.purpose = ime_purpose_code(purpose);
    *guard
}

/// Updates `state`'s IME caret rectangle under its lock and returns the new snapshot.
pub fn update_native_ime_rect(
    state: &Mutex<NativeImeUiSnapshot>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> NativeImeUiSnapshot {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    guard.x = x;
    guard.y = y;
    guard.width = width;
    guard.height = height;
    *guard
}

/// Enqueues a `SurroundingEdit::Replace` edit from a native mobile host input method.
pub fn push_surrounding_replace(
    delete_before_chars: usize,
    delete_after_chars: usize,
    text: String,
) {
    iced_winit::platform_ime::push_surrounding_edit(
        iced_winit::platform_ime::SurroundingEdit::Replace {
            delete_before_chars,
            delete_after_chars,
            text,
        },
    );
}

/// Enqueues a `SurroundingEdit::MergePreviousBlock` edit from a native mobile host input method.
pub fn push_surrounding_merge_prev() {
    iced_winit::platform_ime::push_surrounding_edit(
        iced_winit::platform_ime::SurroundingEdit::MergePreviousBlock,
    );
}

/// Enqueues a `SurroundingEdit::InsertBlockBreak` edit from a native mobile host input method.
pub fn push_surrounding_insert_paragraph_break() {
    iced_winit::platform_ime::push_surrounding_edit(
        iced_winit::platform_ime::SurroundingEdit::InsertBlockBreak,
    );
}

fn clamp_utf8_char_boundary(s: &str, raw: usize) -> usize {
    let mut idx = raw.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Enqueues an `iced_core::Event::InputMethod(Preedit)` from a native mobile host input method.
pub fn push_ime_preedit(text: String, cursor_start_utf8: isize, cursor_end_utf8: isize) {
    let cursor = if cursor_start_utf8 >= 0 && cursor_end_utf8 >= cursor_start_utf8 {
        let start = clamp_utf8_char_boundary(&text, cursor_start_utf8 as usize);
        let end = clamp_utf8_char_boundary(&text, cursor_end_utf8 as usize);
        Some(start..end)
    } else {
        None
    };
    iced_winit::platform_ime::push_core_event(iced_winit::core::Event::InputMethod(
        iced_winit::core::input_method::Event::Preedit(text, cursor),
    ));
}

/// Enqueues an `iced_core::Event::InputMethod(Commit)` from a native mobile host input method.
pub fn push_ime_commit(text: String) {
    iced_winit::platform_ime::push_core_event(iced_winit::core::Event::InputMethod(
        iced_winit::core::input_method::Event::Commit(text),
    ));
}

/// Loads bundled fonts, spellcheck dictionary, and personal dictionary from registered
/// [`MobileAppDirs`] without mutating process environment variables.
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn load_mobile_services(
    dirs: &MobileAppDirs,
) -> (
    folio_typo::FontLibrary,
    Arc<folio_spell::SpellDictionary>,
    folio_spell::PersonalDictionary,
) {
    let fonts = folio_typo::FontLibrary::load_from_dir(dirs.bundled_font_dir.as_deref());
    let dict = dirs
        .bundled_dict_dir
        .as_deref()
        .and_then(|d| folio_spell::SpellDictionary::load_from_file(&d.join("en.fst")).ok())
        .or_else(folio_spell::SpellDictionary::load_default)
        .unwrap_or_else(folio_spell::SpellDictionary::empty);
    let personal =
        folio_spell::PersonalDictionary::load_from_path(&dirs.config_dir.join("personal-dict.txt"));
    (fonts, Arc::new(dict), personal)
}

#[cfg(target_arch = "wasm32")]
mod wasm_bridge {
    use wasm_bindgen::{JsCast, JsValue};

    fn folio_platform_object() -> Option<JsValue> {
        let win = web_sys::window()?;
        let plat = js_sys::Reflect::get(&win, &JsValue::from_str("FolioPlatform")).ok()?;
        plat.is_object().then_some(plat)
    }

    pub(super) fn notify_theme_background(hex: &str, is_dark: bool) {
        let Some(plat) = folio_platform_object() else {
            return;
        };
        if let Ok(val) = js_sys::Reflect::get(&plat, &JsValue::from_str("setThemeBackground"))
            && let Ok(func) = val.dyn_into::<js_sys::Function>()
        {
            let _ = func.call2(&plat, &JsValue::from_str(hex), &JsValue::from_bool(is_dark));
        }
    }

    pub(super) async fn pick_file_to_open(accept: &str) -> Option<(String, Vec<u8>)> {
        let plat = folio_platform_object()?;
        let fn_val = js_sys::Reflect::get(&plat, &JsValue::from_str("pickFileToOpen")).ok()?;
        let func = fn_val.dyn_into::<js_sys::Function>().ok()?;
        let prom_val = func.call1(&plat, &JsValue::from_str(accept)).ok()?;
        let promise = prom_val.dyn_into::<js_sys::Promise>().ok()?;
        let res = wasm_bindgen_futures::JsFuture::from(promise).await.ok()?;
        if res.is_null() || res.is_undefined() {
            return None;
        }
        let name = js_sys::Reflect::get(&res, &JsValue::from_str("name"))
            .ok()
            .and_then(|v| v.as_string())?;
        let bytes_val = js_sys::Reflect::get(&res, &JsValue::from_str("bytes")).ok()?;
        let arr = bytes_val.dyn_into::<js_sys::Uint8Array>().ok()?;
        Some((name, arr.to_vec()))
    }

    pub(super) async fn save_or_export_bytes(
        suggested_name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> bool {
        let Some(plat) = folio_platform_object() else {
            return false;
        };
        let Ok(fn_val) = js_sys::Reflect::get(&plat, &JsValue::from_str("saveOrExportBytes"))
        else {
            return false;
        };
        let Ok(func) = fn_val.dyn_into::<js_sys::Function>() else {
            return false;
        };
        let u8_arr = js_sys::Uint8Array::from(bytes);
        let Ok(prom_val) = func.call3(
            &plat,
            &JsValue::from_str(suggested_name),
            &JsValue::from_str(mime_type),
            &u8_arr,
        ) else {
            return false;
        };
        let Ok(promise) = prom_val.dyn_into::<js_sys::Promise>() else {
            return false;
        };
        wasm_bindgen_futures::JsFuture::from(promise)
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
}
