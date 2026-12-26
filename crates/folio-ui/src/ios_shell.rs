//! Native iOS C FFI entry points (`folio_ios_main`), Objective-C host callback vtable
//! (`FolioIosHostVtable`), and `UITextInput` / `UIKeyboard` / `UIDocumentPicker` bridges.

use crate::app::run_mobile_app;
use crate::platform::{
    MobileAppDirs, NativeImeUiSnapshot, PlatformHostCallbacks, SafeInsets,
    deliver_clipboard_meta_changed, deliver_external_bytes, deliver_lifecycle_suspended,
    deliver_oauth_auth_sheet_cancelled,
    deliver_oauth_callback_url, deliver_picked_file, deliver_redo_request, deliver_safe_insets,
    deliver_system_appearance, deliver_undo_request, load_mobile_services, push_ime_commit,
    push_ime_preedit, push_surrounding_insert_paragraph_break, push_surrounding_merge_prev,
    push_surrounding_replace, set_host_callbacks, set_mobile_app_dirs, surrounding_snapshot_json,
    update_native_ime_enabled, update_native_ime_rect,
};
use crate::theme::SystemAppearance;
use iced_winit::clipboard::{HostClipboardBackend, set_host_clipboard_backend};
use iced_winit::core::input_method::Purpose;
use iced_winit::platform_ime::{PlatformImeBackend, SurroundingText, set_ime_backend};
use iced_winit::vsync::{
    PlatformVsyncBackend, deliver_vsync, reset_on_lifecycle, set_vsync_backend,
};
use std::ffi::{CStr, CString, c_char};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// C-ABI callback vtable registered by `mobile/ios/FolioIosBridge.m` before calling
/// [`folio_ios_main`]. Every function pointer is nullable and safely ignored when unset.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FolioIosHostVtable {
    pub set_ime_state:
        Option<extern "C" fn(enabled: bool, purpose: i32, x: f32, y: f32, width: f32, height: f32)>,
    pub set_surrounding_text: Option<
        extern "C" fn(
            active: bool,
            text_utf8: *const c_char,
            cursor_utf16: usize,
            anchor_utf16: usize,
            has_prev_block: bool,
        ),
    >,
    pub clipboard_write: Option<extern "C" fn(utf8_text: *const c_char)>,
    pub clipboard_read: Option<extern "C" fn() -> *mut c_char>,
    pub free_host_string: Option<extern "C" fn(ptr: *mut c_char)>,
    pub open_file_picker: Option<extern "C" fn(request_id: u64, accept_utf8: *const c_char)>,
    pub save_file_bytes: Option<
        extern "C" fn(
            suggested_name_utf8: *const c_char,
            mime_type_utf8: *const c_char,
            bytes: *const u8,
            len: usize,
        ),
    >,
    pub set_theme: Option<extern "C" fn(hex_bg_utf8: *const c_char, is_dark: bool)>,
    pub open_url: Option<extern "C" fn(url_utf8: *const c_char)>,
    pub set_undo_state: Option<extern "C" fn(can_undo: bool, can_redo: bool)>,
    pub set_theme_follows_system: Option<extern "C" fn(follows_system: bool)>,
    pub open_oauth_auth_sheet: Option<
        extern "C" fn(auth_url_utf8: *const c_char, redirect_prefix_utf8: *const c_char) -> bool,
    >,
    pub request_show_keyboard: Option<extern "C" fn()>,
    pub request_vsync_frame: Option<extern "C" fn()>,
}

struct IosVtableHost {
    vtable: Mutex<FolioIosHostVtable>,
    ime_snapshot: Mutex<NativeImeUiSnapshot>,
}

static IOS_HOST: OnceLock<Arc<IosVtableHost>> = OnceLock::new();

fn ios_host() -> Arc<IosVtableHost> {
    Arc::clone(IOS_HOST.get_or_init(|| {
        Arc::new(IosVtableHost {
            vtable: Mutex::new(FolioIosHostVtable::default()),
            ime_snapshot: Mutex::new(NativeImeUiSnapshot::default()),
        })
    }))
}

fn c_string_lossy(s: &str) -> CString {
    match CString::new(s) {
        Ok(c) => c,
        Err(_) => {
            let cleaned: String = s.chars().filter(|c| *c != '\0').collect();
            CString::new(cleaned).unwrap_or_default()
        }
    }
}

/// Converts a nullable C UTF-8 pointer into an owned `String` (empty if null).
unsafe fn read_c_str_lossy(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: caller guarantees `ptr` points to a valid NUL-terminated C string.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Copies a nullable `(ptr, len)` byte buffer into a Rust `Vec<u8>`.
unsafe fn read_c_bytes(ptr: *const u8, len: usize) -> Vec<u8> {
    if ptr.is_null() || len == 0 {
        return Vec::new();
    }
    // SAFETY: caller guarantees `ptr` is valid for `len` readable bytes.
    unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec()
}

impl IosVtableHost {
    fn current_vtable(&self) -> FolioIosHostVtable {
        *self.vtable.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify_ime_state(&self, snap: NativeImeUiSnapshot) {
        if let Some(cb) = self.current_vtable().set_ime_state {
            cb(
                snap.enabled,
                snap.purpose,
                snap.x,
                snap.y,
                snap.width,
                snap.height,
            );
        }
    }
}

impl PlatformImeBackend for IosVtableHost {
    fn set_ime_enabled(&self, enabled: bool, purpose: Purpose) {
        let snap = update_native_ime_enabled(&self.ime_snapshot, enabled, purpose);
        self.notify_ime_state(snap);
    }

    fn set_cursor_rect(&self, x: f32, y: f32, width: f32, height: f32) {
        let snap = update_native_ime_rect(&self.ime_snapshot, x, y, width, height);
        self.notify_ime_state(snap);
    }

    fn set_surrounding_text(&self, state: Option<&SurroundingText>) {
        let Some(cb) = self.current_vtable().set_surrounding_text else {
            return;
        };
        match state {
            Some(sur) => {
                let c_text = c_string_lossy(&sur.text);
                cb(
                    true,
                    c_text.as_ptr(),
                    sur.cursor_utf16,
                    sur.anchor_utf16,
                    sur.has_previous_block,
                );
            }
            None => {
                let empty = c_string_lossy("");
                cb(false, empty.as_ptr(), 0, 0, false);
            }
        }
    }

    fn request_show_keyboard(&self) {
        if let Some(cb) = self.current_vtable().request_show_keyboard {
            cb();
        }
    }
}

impl PlatformVsyncBackend for IosVtableHost {
    fn request_vsync_frame(&self) {
        if let Some(cb) = self.current_vtable().request_vsync_frame {
            cb();
        }
    }
}

impl HostClipboardBackend for IosVtableHost {
    fn read(&self) -> Option<String> {
        let vt = self.current_vtable();
        let read_cb = vt.clipboard_read?;
        let ptr = read_cb();
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `clipboard_read` returns a host-allocated NUL-terminated UTF-8 C string.
        let text = unsafe { read_c_str_lossy(ptr) };
        if let Some(free_cb) = vt.free_host_string {
            free_cb(ptr);
        }
        Some(text)
    }

    fn write(&self, text: &str) {
        if let Some(cb) = self.current_vtable().clipboard_write {
            let c_text = c_string_lossy(text);
            cb(c_text.as_ptr());
        }
    }
}

impl PlatformHostCallbacks for IosVtableHost {
    fn open_file_picker(&self, request_id: u64, accept: &str) {
        if let Some(cb) = self.current_vtable().open_file_picker {
            let c_accept = c_string_lossy(accept);
            cb(request_id, c_accept.as_ptr());
        }
    }

    fn save_file_bytes(&self, suggested_name: &str, mime_type: &str, bytes: &[u8]) {
        if let Some(cb) = self.current_vtable().save_file_bytes {
            let c_name = c_string_lossy(suggested_name);
            let c_mime = c_string_lossy(mime_type);
            cb(c_name.as_ptr(), c_mime.as_ptr(), bytes.as_ptr(), bytes.len());
        }
    }

    fn set_theme(&self, hex_bg: &str, is_dark: bool) {
        if let Some(cb) = self.current_vtable().set_theme {
            let c_hex = c_string_lossy(hex_bg);
            cb(c_hex.as_ptr(), is_dark);
        }
    }

    fn set_theme_follows_system(&self, follows_system: bool) {
        if let Some(cb) = self.current_vtable().set_theme_follows_system {
            cb(follows_system);
        }
    }

    fn set_back_target(&self, _has_target: bool) {}

    fn set_undo_state(&self, can_undo: bool, can_redo: bool) {
        if let Some(cb) = self.current_vtable().set_undo_state {
            cb(can_undo, can_redo);
        }
    }

    fn open_url(&self, url: &str) {
        if let Some(cb) = self.current_vtable().open_url {
            let c_url = c_string_lossy(url);
            cb(c_url.as_ptr());
        }
    }

    fn open_oauth_auth_sheet(&self, auth_url: &str, redirect_prefix: &str) -> bool {
        let Some(cb) = self.current_vtable().open_oauth_auth_sheet else {
            return false;
        };
        let c_auth_url = c_string_lossy(auth_url);
        let c_redirect_prefix = c_string_lossy(redirect_prefix);
        cb(c_auth_url.as_ptr(), c_redirect_prefix.as_ptr())
    }
}

/// Registers Objective-C host callbacks with Folio's IME, VSync, clipboard, and platform bridges.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_register_host_callbacks(vtable: FolioIosHostVtable) {
    let host = ios_host();
    *host.vtable.lock().unwrap_or_else(|e| e.into_inner()) = vtable;
    set_ime_backend(Arc::clone(&host) as Arc<dyn PlatformImeBackend>);
    set_host_clipboard_backend(Arc::clone(&host) as Arc<dyn HostClipboardBackend>);
    if vtable.request_vsync_frame.is_some() {
        set_vsync_backend(Arc::clone(&host) as Arc<dyn PlatformVsyncBackend>);
    }
    set_host_callbacks(host as Arc<dyn PlatformHostCallbacks>);
}

/// Native iOS entry point invoked from `mobile/ios/main.m`.
///
/// # Safety
/// Every non-null path pointer must point to a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_main(
    bundle_resource_dir: *const c_char,
    app_support_dir: *const c_char,
    documents_dir: *const c_char,
    cache_dir: *const c_char,
) {
    // SAFETY: Caller guarantees each non-null pointer is a valid NUL-terminated UTF-8 C string.
    let bundle_str = unsafe { read_c_str_lossy(bundle_resource_dir) };
    let support_str = unsafe { read_c_str_lossy(app_support_dir) };
    let docs_str = unsafe { read_c_str_lossy(documents_dir) };
    let cache_str = unsafe { read_c_str_lossy(cache_dir) };

    let support_root = if support_str.is_empty() {
        std::env::temp_dir().join("folio-support")
    } else {
        PathBuf::from(support_str)
    };
    let config_dir = support_root.join("config");
    let data_dir = support_root.join("data");
    let documents_path = if docs_str.is_empty() {
        support_root.join("documents")
    } else {
        PathBuf::from(docs_str)
    };
    let cache_path = if cache_str.is_empty() {
        support_root.join("cache")
    } else {
        PathBuf::from(cache_str)
    };
    for dir in [&config_dir, &data_dir, &documents_path, &cache_path] {
        let _ = std::fs::create_dir_all(dir);
    }

    let bundle_root = (!bundle_str.is_empty()).then(|| PathBuf::from(bundle_str));
    let dirs = MobileAppDirs {
        config_dir,
        data_dir,
        cache_dir: cache_path,
        documents_dir: documents_path,
        bundled_font_dir: bundle_root.as_ref().map(|r| r.join("fonts")),
        bundled_dict_dir: bundle_root,
    };
    set_mobile_app_dirs(dirs.clone());

    let host = ios_host();
    set_ime_backend(Arc::clone(&host) as Arc<dyn PlatformImeBackend>);
    set_host_clipboard_backend(Arc::clone(&host) as Arc<dyn HostClipboardBackend>);
    set_host_callbacks(host as Arc<dyn PlatformHostCallbacks>);

    let (fonts, spell_dict, _personal_dict) = load_mobile_services(&dirs);
    let _ = run_mobile_app(fonts, spell_dict, (390.0, 844.0));
}

/// Delivers updated iOS `safeAreaInsets` and `UIKeyboard` overlap (in logical points) to Folio.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_safe_insets(
    top: f64,
    right: f64,
    bottom: f64,
    left: f64,
    ime_bottom: f64,
) {
    deliver_safe_insets(SafeInsets {
        top: top as f32,
        right: right as f32,
        bottom: bottom as f32,
        left: left as f32,
        ime_bottom: ime_bottom as f32,
    });
}

/// Delivers privacy-safe iOS `UIPasteboard` metadata (`hasStrings` + `changeCount` diff) to Folio
/// without reading `UIPasteboard.string` or triggering iOS 16+ paste banners.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_clipboard_meta_changed(has_text: bool, external_changed: bool) {
    deliver_clipboard_meta_changed(has_text, external_changed);
}

/// Queues a `SurroundingEdit::Replace` mutation from iOS `FolioTextInputView`.
///
/// # Safety
/// If `utf8_text` is non-null, it must point to a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_on_surrounding_replace(
    delete_before_chars: usize,
    delete_after_chars: usize,
    utf8_text: *const c_char,
) {
    // SAFETY: Caller guarantees `utf8_text` is null or a valid NUL-terminated UTF-8 C string.
    let text = unsafe { read_c_str_lossy(utf8_text) };
    push_surrounding_replace(delete_before_chars, delete_after_chars, text);
}

/// Queues a `SurroundingEdit::MergePreviousBlock` mutation when iOS Backspace crosses offset 0.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_surrounding_merge_prev() {
    push_surrounding_merge_prev();
}

/// Queues a `SurroundingEdit::InsertBlockBreak` mutation when iOS Return inserts a paragraph break.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_surrounding_insert_paragraph_break() {
    push_surrounding_insert_paragraph_break();
}

/// Queues an IME composition `Preedit` event from iOS `setMarkedText`.
///
/// # Safety
/// If `utf8_text` is non-null, it must point to a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_on_ime_preedit(
    utf8_text: *const c_char,
    cursor_start_utf8: isize,
    cursor_end_utf8: isize,
) {
    // SAFETY: Caller guarantees `utf8_text` is null or a valid NUL-terminated UTF-8 C string.
    let text = unsafe { read_c_str_lossy(utf8_text) };
    push_ime_preedit(text, cursor_start_utf8, cursor_end_utf8);
}

/// Queues an IME `Commit` event from iOS `insertText`.
///
/// # Safety
/// If `utf8_text` is non-null, it must point to a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_on_ime_commit(utf8_text: *const c_char) {
    // SAFETY: Caller guarantees `utf8_text` is null or a valid NUL-terminated UTF-8 C string.
    let text = unsafe { read_c_str_lossy(utf8_text) };
    push_ime_commit(text);
}

/// Delivers an iOS system Undo request (3-finger gesture, keyboard shortcut, or shake) to Folio.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_undo() {
    deliver_undo_request();
}

/// Delivers an iOS system Redo request (3-finger gesture, keyboard shortcut, or shake) to Folio.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_redo() {
    deliver_redo_request();
}

/// Returns a newly allocated NUL-terminated JSON string of the latest cached `SurroundingText`.
///
/// The caller must free the returned pointer via [`folio_ios_free_rust_string`].
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_get_surrounding_json() -> *mut c_char {
    c_string_lossy(&surrounding_snapshot_json()).into_raw()
}

/// Frees a C string previously returned by [`folio_ios_get_surrounding_json`].
///
/// # Safety
/// `ptr` must be null or a pointer previously returned by [`folio_ios_get_surrounding_json`] and
/// not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_free_rust_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        // SAFETY: `ptr` was allocated via `CString::into_raw` by this crate.
        drop(unsafe { CString::from_raw(ptr) });
    }
}

/// Delivers file bytes picked via `UIDocumentPickerViewController`.
///
/// # Safety
/// `name_utf8` must be null or NUL-terminated UTF-8; `bytes` must be valid for `len` bytes if non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_on_picked_file(
    request_id: u64,
    name_utf8: *const c_char,
    bytes: *const u8,
    len: usize,
) {
    // SAFETY: Caller guarantees pointer validity.
    let name = unsafe { read_c_str_lossy(name_utf8) };
    let data = unsafe { read_c_bytes(bytes, len) };
    let final_name = if name.is_empty() {
        "Untitled.md".to_owned()
    } else {
        name
    };
    deliver_picked_file(request_id, final_name, data);
}

/// Delivers external file bytes opened via iOS `application:openURL:options:`.
///
/// # Safety
/// `name_utf8` must be null or NUL-terminated UTF-8; `bytes` must be valid for `len` bytes if non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_on_external_bytes(
    name_utf8: *const c_char,
    bytes: *const u8,
    len: usize,
) {
    // SAFETY: Caller guarantees pointer validity.
    let name = unsafe { read_c_str_lossy(name_utf8) };
    let data = unsafe { read_c_bytes(bytes, len) };
    let final_name = if name.is_empty() {
        "Untitled.md".to_owned()
    } else {
        name
    };
    deliver_external_bytes(final_name, data);
}

/// Delivers an OAuth redirect callback URL from an iOS custom-scheme deep link or native auth sheet.
///
/// # Safety
/// If `url_utf8` is non-null, it must point to a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn folio_ios_on_oauth_callback_url(url_utf8: *const c_char) {
    // SAFETY: Caller guarantees `url_utf8` is null or a valid NUL-terminated UTF-8 C string.
    let url = unsafe { read_c_str_lossy(url_utf8) };
    deliver_oauth_callback_url(url);
}

/// Notifies Folio that the native iOS OAuth auth-sheet modal was cancelled or dismissed before a
/// redirect callback URL arrived.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_oauth_auth_sheet_cancelled() {
    deliver_oauth_auth_sheet_cancelled();
}

/// Delivers the live iOS system color-scheme appearance (`Dark` or `Light`) to Folio.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_system_appearance_changed(is_dark: bool) {
    deliver_system_appearance(if is_dark {
        SystemAppearance::Dark
    } else {
        SystemAppearance::Light
    });
}

/// Delivers one hardware `CADisplayLink` VSync tick (`frame_time_nanos` in monotonic nanoseconds)
/// into `iced_winit`'s frame pacer.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_vsync_frame(frame_time_nanos: i64) {
    deliver_vsync(frame_time_nanos);
}

/// Notifies Folio that iOS entered an inactive or background lifecycle state, resetting armed
/// VSync pacer state and flushing dirty autosaves before suspension.
#[unsafe(no_mangle)]
pub extern "C" fn folio_ios_on_lifecycle_suspended() {
    reset_on_lifecycle();
    deliver_lifecycle_suspended();
}
