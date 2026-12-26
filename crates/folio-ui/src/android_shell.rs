//! Native Android entry point (`android_main`), APK asset extraction, JNI `MainActivity` bridge
//! for `PlatformImeBackend`, `HostClipboardBackend`, and `PlatformHostCallbacks`, and exported
//! `Java_dev_alexispurslane_folio_MainActivity_*` native methods.

use crate::app::run_mobile_app;
use crate::platform::{
    HostDocSaveRef, HostDocumentUri, HostSaveOutcome, MobileAppDirs, NativeImeUiSnapshot,
    PlatformHostCallbacks, SafeInsets, deliver_back_pressed, deliver_clipboard_meta_changed,
    deliver_external_bytes_with_uri, deliver_host_save_completed, deliver_lifecycle_suspended,
    deliver_oauth_auth_sheet_cancelled, deliver_oauth_callback_url, deliver_picked_file_with_uri,
    deliver_redo_request, deliver_safe_insets, deliver_system_appearance, deliver_undo_request,
    load_mobile_services, push_ime_commit, push_ime_preedit,
    push_surrounding_insert_paragraph_break, push_surrounding_merge_prev, push_surrounding_replace,
    set_host_callbacks, set_mobile_app_dirs, surrounding_snapshot_json, update_native_ime_enabled,
    update_native_ime_rect,
};
use crate::theme::SystemAppearance;
use iced_winit::clipboard::{HostClipboardBackend, set_host_clipboard_backend};
use iced_winit::core::input_method::Purpose;
use iced_winit::platform_ime::{PlatformImeBackend, SurroundingText, set_ime_backend};
use iced_winit::vsync::{PlatformVsyncBackend, deliver_vsync, set_vsync_backend};
use jni::errors::LogErrorAndDefault;
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::refs::Global;
use jni::sys::{jboolean, jfloat, jint, jlong, jobject};
use jni::vm::JavaVM;
use jni::{Env, EnvUnowned, JValue, jni_sig, jni_str};
use std::ffi::{CStr, CString, c_void};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// Status codes passed by `MainActivity.nativeOnHostSaveResult`.
/// Keep in sync with `MainActivity.HOST_SAVE_*`:
/// - `0` (`HOST_SAVE_WRITTEN`): write succeeded (`HostSaveOutcome::Written`).
/// - `1` (`HOST_SAVE_FALLBACK_SAVE_AS`): write rejected for permission/read-only reasons
///   (`HostSaveOutcome::FallbackToSaveAs`).
/// - `2` (`HOST_SAVE_CANCELLED`): user cancelled Save As picker (`HostSaveOutcome::Cancelled`).
/// - `3` (`HOST_SAVE_FAILED`) or any other code: write failed (`HostSaveOutcome::Failed`).
const HOST_SAVE_WRITTEN: jint = 0;
const HOST_SAVE_FALLBACK_SAVE_AS: jint = 1;
const HOST_SAVE_CANCELLED: jint = 2;

#[repr(C)]
struct AChoreographer {
    _opaque: [u8; 0],
}

type ChoreographerFrameCallback64 = Option<unsafe extern "C" fn(i64, *mut c_void)>;

unsafe extern "C" {
    fn AChoreographer_getInstance() -> *mut AChoreographer;
    fn AChoreographer_postFrameCallback64(
        choreographer: *mut AChoreographer,
        callback: ChoreographerFrameCallback64,
        data: *mut c_void,
    );
}

unsafe extern "C" fn on_choreographer_frame64(frame_time_nanos: i64, _data: *mut c_void) {
    deliver_vsync(frame_time_nanos);
}

/// Dedicated native `ALooper` + `AChoreographer` thread pacing Android Vulkan frames to exact
/// hardware VSync with zero JNI calls per frame and 0.0% idle CPU.
struct AndroidChoreographerVsync {
    looper: ndk::looper::ForeignLooper,
    arm_pending: Arc<AtomicBool>,
}

impl AndroidChoreographerVsync {
    fn spawn() -> Option<Arc<Self>> {
        let arm_pending = Arc::new(AtomicBool::new(false));
        let worker_arm = Arc::clone(&arm_pending);
        let (tx, rx) = mpsc::sync_channel::<Option<ndk::looper::ForeignLooper>>(1);
        let spawned = std::thread::Builder::new()
            .name("folio-vsync".to_owned())
            .spawn(move || {
                let thread_looper = ndk::looper::ThreadLooper::prepare();
                let foreign = thread_looper.as_foreign().clone();
                // SAFETY: `thread_looper` is prepared on this thread; API >= 29 guarantees
                // `AChoreographer_getInstance` and `AChoreographer_postFrameCallback64`.
                let choreographer = unsafe { AChoreographer_getInstance() };
                if choreographer.is_null() {
                    let _ = tx.send(None);
                    return;
                }
                let _ = tx.send(Some(foreign));
                loop {
                    if worker_arm.swap(false, Ordering::AcqRel) {
                        // SAFETY: `choreographer` belongs to this thread's `ALooper`, and
                        // `on_choreographer_frame64` only calls thread-safe `deliver_vsync`.
                        unsafe {
                            AChoreographer_postFrameCallback64(
                                choreographer,
                                Some(on_choreographer_frame64),
                                std::ptr::null_mut(),
                            );
                        }
                    }
                    let _ = thread_looper.poll_once();
                }
            });
        if spawned.is_err() {
            return None;
        }
        let looper = rx.recv().ok()??;
        Some(Arc::new(Self {
            looper,
            arm_pending,
        }))
    }
}

impl PlatformVsyncBackend for AndroidChoreographerVsync {
    fn request_vsync_frame(&self) {
        if !self.arm_pending.swap(true, Ordering::AcqRel) {
            self.looper.wake();
        }
    }
}

struct AndroidJniHost {
    vm: JavaVM,
    activity_class: Global<JClass<'static>>,
    ime_snapshot: Mutex<NativeImeUiSnapshot>,
}

impl AndroidJniHost {
    fn from_app(app: &android_activity::AndroidApp) -> Option<Arc<Self>> {
        let vm_ptr = app.vm_as_ptr();
        let activity_ptr = app.activity_as_ptr();
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return None;
        }
        // SAFETY: `android_activity::AndroidApp` guarantees `vm_as_ptr()` and `activity_as_ptr()`
        // remain valid for the duration of `android_main`.
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
        let raw_activity = activity_ptr as jobject;
        let activity_class = vm
            .attach_current_thread(|env| -> jni::errors::Result<Global<JClass<'static>>> {
                // SAFETY: `raw_activity` is the live JNI reference for the current NativeActivity.
                let activity = unsafe { env.as_cast_raw::<JObject<'_>>(&raw_activity)? };
                let cls = env.get_object_class(&activity)?;
                env.new_global_ref(cls)
            })
            .ok()?;
        Some(Arc::new(Self {
            vm,
            activity_class,
            ime_snapshot: Mutex::new(NativeImeUiSnapshot::default()),
        }))
    }

    fn with_env_graceful<T, F>(&self, f: F) -> Option<T>
    where
        F: FnOnce(&mut Env<'_>, &Global<JClass<'static>>) -> jni::errors::Result<T>,
    {
        let res = self.vm.attach_current_thread(|env| {
            let outcome = f(env, &self.activity_class);
            if env.exception_check() {
                env.exception_clear();
            }
            outcome
        });
        res.ok()
    }

    fn push_ime_state_to_java(&self, snap: NativeImeUiSnapshot) {
        let _ = self.with_env_graceful(|env, cls| {
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustImeState"),
                jni_sig!("(ZIFFFF)V"),
                &[
                    JValue::Bool(snap.enabled),
                    JValue::Int(snap.purpose),
                    JValue::Float(snap.x),
                    JValue::Float(snap.y),
                    JValue::Float(snap.width),
                    JValue::Float(snap.height),
                ],
            )?;
            Ok(())
        });
    }
}

impl PlatformImeBackend for AndroidJniHost {
    fn set_ime_enabled(&self, enabled: bool, purpose: Purpose) {
        let snap = update_native_ime_enabled(&self.ime_snapshot, enabled, purpose);
        self.push_ime_state_to_java(snap);
    }

    fn set_cursor_rect(&self, x: f32, y: f32, width: f32, height: f32) {
        let snap = update_native_ime_rect(&self.ime_snapshot, x, y, width, height);
        self.push_ime_state_to_java(snap);
    }

    fn set_surrounding_text(&self, state: Option<&SurroundingText>) {
        let _ = self.with_env_graceful(|env, cls| {
            let (active, text, cursor_u16, anchor_u16, has_prev) = match state {
                Some(sur) => (
                    true,
                    sur.text.as_str(),
                    sur.cursor_utf16.min(i32::MAX as usize) as jint,
                    sur.anchor_utf16.min(i32::MAX as usize) as jint,
                    sur.has_previous_block,
                ),
                None => (false, "", 0, 0, false),
            };
            let jtext = JString::from_str(env, text)?;
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustSurroundingChanged"),
                jni_sig!("(ZLjava/lang/String;IIZ)V"),
                &[
                    JValue::Bool(active),
                    JValue::from(&jtext),
                    JValue::Int(cursor_u16),
                    JValue::Int(anchor_u16),
                    JValue::Bool(has_prev),
                ],
            )?;
            Ok(())
        });
    }

    fn request_show_keyboard(&self) {
        let _ = self.with_env_graceful(|env, cls| {
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustRequestShowIme"),
                jni_sig!("()V"),
                &[],
            )?;
            Ok(())
        });
    }
}

impl HostClipboardBackend for AndroidJniHost {
    fn read(&self) -> Option<String> {
        self.with_env_graceful(|env, cls| {
            let val = env.call_static_method(
                cls,
                jni_str!("onRustClipboardRead"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?;
            let obj = val.l()?;
            if obj.is_null() {
                return Ok(None);
            }
            let jstr = env.cast_local::<JString>(obj)?;
            let text = jstr.try_to_string(env)?;
            Ok(Some(text))
        })
        .flatten()
    }

    fn write(&self, text: &str) {
        let _ = self.with_env_graceful(|env, cls| {
            let jtext = JString::from_str(env, text)?;
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustClipboardWrite"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[JValue::from(&jtext)],
            )?;
            Ok(())
        });
    }
}

impl PlatformHostCallbacks for AndroidJniHost {
    fn open_file_picker(&self, request_id: u64, accept: &str) {
        let _ = self.with_env_graceful(|env, cls| {
            let jaccept = JString::from_str(env, accept)?;
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustOpenFilePicker"),
                jni_sig!("(JLjava/lang/String;)V"),
                &[JValue::Long(request_id as jlong), JValue::from(&jaccept)],
            )?;
            Ok(())
        });
    }

    fn save_file_bytes(&self, suggested_name: &str, mime_type: &str, bytes: &[u8]) {
        let _ = self.with_env_graceful(|env, cls| {
            let jname = JString::from_str(env, suggested_name)?;
            let jmime = JString::from_str(env, mime_type)?;
            let jbytes = env.byte_array_from_slice(bytes)?;
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustSaveFileBytes"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;[B)V"),
                &[
                    JValue::from(&jname),
                    JValue::from(&jmime),
                    JValue::from(&jbytes),
                ],
            )?;
            Ok(())
        });
    }

    fn save_file_bytes_for_doc(
        &self,
        save_ref: HostDocSaveRef,
        suggested_name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) {
        let _ = self.with_env_graceful(|env, cls| {
            let jname = JString::from_str(env, suggested_name)?;
            let jmime = JString::from_str(env, mime_type)?;
            let jbytes = env.byte_array_from_slice(bytes)?;
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustSaveFileBytesForDoc"),
                jni_sig!("(JJLjava/lang/String;Ljava/lang/String;[B)V"),
                &[
                    JValue::Long(save_ref.doc_id as jlong),
                    JValue::Long(save_ref.doc_version as jlong),
                    JValue::from(&jname),
                    JValue::from(&jmime),
                    JValue::from(&jbytes),
                ],
            )?;
            Ok(())
        });
    }

    fn save_to_host_uri(
        &self,
        save_ref: HostDocSaveRef,
        uri: &HostDocumentUri,
        bytes: &[u8],
    ) -> bool {
        self.with_env_graceful(|env, cls| {
            let juri = JString::from_str(env, uri.as_str())?;
            let jbytes = env.byte_array_from_slice(bytes)?;
            let val = env.call_static_method(
                cls,
                jni_str!("onRustSaveToHostUri"),
                jni_sig!("(JJLjava/lang/String;[B)Z"),
                &[
                    JValue::Long(save_ref.doc_id as jlong),
                    JValue::Long(save_ref.doc_version as jlong),
                    JValue::from(&juri),
                    JValue::from(&jbytes),
                ],
            )?;
            val.z()
        })
        .unwrap_or(false)
    }

    fn set_theme(&self, hex_bg: &str, is_dark: bool) {
        let _ = self.with_env_graceful(|env, cls| {
            let jhex = JString::from_str(env, hex_bg)?;
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustSetTheme"),
                jni_sig!("(Ljava/lang/String;Z)V"),
                &[JValue::from(&jhex), JValue::Bool(is_dark)],
            )?;
            Ok(())
        });
    }

    fn set_back_target(&self, has_target: bool) {
        let _ = self.with_env_graceful(|env, cls| {
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustSetBackTarget"),
                jni_sig!("(Z)V"),
                &[JValue::Bool(has_target)],
            )?;
            Ok(())
        });
    }

    fn open_url(&self, url: &str) {
        let _ = self.with_env_graceful(|env, cls| {
            let jurl = JString::from_str(env, url)?;
            let _ = env.call_static_method(
                cls,
                jni_str!("onRustOpenUrl"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[JValue::from(&jurl)],
            )?;
            Ok(())
        });
    }

    fn open_oauth_auth_sheet(&self, auth_url: &str, redirect_prefix: &str) -> bool {
        self.with_env_graceful(|env, cls| {
            let jauth = JString::from_str(env, auth_url)?;
            let jredirect = JString::from_str(env, redirect_prefix)?;
            let val = env.call_static_method(
                cls,
                jni_str!("onRustOpenOAuthAuthSheet"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Z"),
                &[JValue::from(&jauth), JValue::from(&jredirect)],
            )?;
            val.z()
        })
        .unwrap_or(false)
    }
}

fn extract_single_asset(
    asset_manager: &ndk::asset::AssetManager,
    asset_rel: &CStr,
    dest_path: &Path,
) {
    let Some(mut asset) = asset_manager.open(asset_rel) else {
        return;
    };
    let expected_len = asset.length() as u64;
    if std::fs::metadata(dest_path)
        .ok()
        .is_some_and(|meta| meta.len() == expected_len)
    {
        return;
    }
    if let Ok(slice) = asset.buffer() {
        let _ = std::fs::write(dest_path, slice);
        return;
    }
    let mut bytes = Vec::with_capacity(asset.length());
    if asset.read_to_end(&mut bytes).is_ok() {
        let _ = std::fs::write(dest_path, &bytes);
    }
}

fn extract_bundled_apk_assets(app: &android_activity::AndroidApp, bundled_dir: &Path) {
    let fonts_dir = bundled_dir.join("fonts");
    let _ = std::fs::create_dir_all(&fonts_dir);
    let asset_manager = app.asset_manager();

    if let Some(font_entries) = asset_manager.open_dir(c"fonts") {
        for entry in font_entries {
            let name = entry.to_string_lossy();
            if name.is_empty() || name.contains('/') || name.contains('\\') {
                continue;
            }
            if let Ok(rel_cstr) = CString::new(format!("fonts/{name}")) {
                extract_single_asset(&asset_manager, &rel_cstr, &fonts_dir.join(name.as_ref()));
            }
        }
    }

    extract_single_asset(&asset_manager, c"en.fst", &bundled_dir.join("en.fst"));
}

fn prepare_android_dirs(app: &android_activity::AndroidApp) -> MobileAppDirs {
    let root = app
        .internal_data_path()
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp/folio"));
    let config_dir = root.join("config");
    let data_dir = root.join("data");
    let cache_dir = root.join("cache");
    let documents_dir = root.join("documents");
    let bundled_dir = root.join("bundled");
    let bundled_font_dir = bundled_dir.join("fonts");

    for dir in [
        &config_dir,
        &data_dir,
        &cache_dir,
        &documents_dir,
        &bundled_font_dir,
    ] {
        let _ = std::fs::create_dir_all(dir);
    }
    extract_bundled_apk_assets(app, &bundled_dir);

    MobileAppDirs {
        config_dir,
        data_dir,
        cache_dir,
        documents_dir,
        bundled_font_dir: Some(bundled_font_dir),
        bundled_dict_dir: Some(bundled_dir),
    }
}

/// NativeActivity entry point invoked by `android-activity` on the native application thread.
#[unsafe(no_mangle)]
pub fn android_main(app: android_activity::AndroidApp) {
    let dirs = prepare_android_dirs(&app);
    set_mobile_app_dirs(dirs.clone());

    if let Some(host) = AndroidJniHost::from_app(&app) {
        set_ime_backend(Arc::clone(&host) as Arc<dyn PlatformImeBackend>);
        set_host_clipboard_backend(Arc::clone(&host) as Arc<dyn HostClipboardBackend>);
        set_host_callbacks(host as Arc<dyn PlatformHostCallbacks>);
    }
    if let Some(vsync) = AndroidChoreographerVsync::spawn() {
        set_vsync_backend(vsync as Arc<dyn PlatformVsyncBackend>);
    }

    iced_winit::set_android_app(app);
    let (fonts, spell_dict, _personal_dict) = load_mobile_services(&dirs);
    let _ = run_mobile_app(fonts, spell_dict, (390.0, 844.0));
}

/// Delivers updated Android `WindowInsets` and soft-keyboard height (in logical pixels) to Folio.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnSafeInsets<'local>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    top: jfloat,
    right: jfloat,
    bottom: jfloat,
    left: jfloat,
    ime_bottom: jfloat,
) {
    deliver_safe_insets(SafeInsets {
        top,
        right,
        bottom,
        left,
        ime_bottom,
    });
}

/// Queues a `SurroundingEdit::Replace` mutation from Android `FolioImeView`'s `InputConnection`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnSurroundingReplace<
    'local,
>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    delete_before_chars: jint,
    delete_after_chars: jint,
    text: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let replacement = if text.is_null() {
                String::new()
            } else {
                text.try_to_string(env)?
            };
            push_surrounding_replace(
                delete_before_chars.max(0) as usize,
                delete_after_chars.max(0) as usize,
                replacement,
            );
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

/// Queues a `SurroundingEdit::MergePreviousBlock` mutation when soft Backspace crosses offset 0.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnSurroundingMergePrev<
    'local,
>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    push_surrounding_merge_prev();
}

/// Queues a `SurroundingEdit::InsertBlockBreak` mutation when the soft keyboard sends Enter.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnSurroundingInsertParagraphBreak<
    'local,
>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    push_surrounding_insert_paragraph_break();
}

/// Queues an IME composition `Preedit` event from Android `InputConnection.setComposingText`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnImePreedit<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
    cursor_start_utf8: jint,
    cursor_end_utf8: jint,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let preedit = if text.is_null() {
                String::new()
            } else {
                text.try_to_string(env)?
            };
            push_ime_preedit(
                preedit,
                cursor_start_utf8 as isize,
                cursor_end_utf8 as isize,
            );
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

/// Queues an IME `Commit` event from Android `InputConnection.commitText`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnImeCommit<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let committed = if text.is_null() {
                String::new()
            } else {
                text.try_to_string(env)?
            };
            push_ime_commit(committed);
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

/// Delivers a host-shell Undo request from the Android IME toolbar or shortcut into Folio.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnUndo<'local>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    deliver_undo_request();
}

/// Delivers a host-shell Redo request from the Android IME toolbar or shortcut into Folio.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnRedo<'local>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    deliver_redo_request();
}

/// Returns the latest cached `SurroundingText` snapshot as JSON in `O(1)` without locking `FolioApp`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeGetSurroundingSnapshotJson<
    'local,
>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    unowned_env
        .with_env(|env| -> jni::errors::Result<JString<'local>> {
            JString::from_str(env, surrounding_snapshot_json())
        })
        .resolve::<LogErrorAndDefault>()
}

/// Delivers privacy-safe Android clipboard presence/change metadata without reading clip text.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnClipboardMetaChanged<
    'local,
>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    has_text: jboolean,
    external_changed: jboolean,
) {
    deliver_clipboard_meta_changed(has_text, external_changed);
}

/// Flushes dirty crash-recovery autosave snapshots immediately when Android pauses the activity.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnLifecycleSuspended<
    'local,
>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    deliver_lifecycle_suspended();
}

/// Handles Android hardware/gesture Back press, returning `true` when Folio consumed the event.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnBackPressed<'local>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jboolean {
    deliver_back_pressed()
}

fn decode_optional_jstring(env: &Env<'_>, value: &JString<'_>) -> jni::errors::Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let text = value.try_to_string(env)?;
    Ok((!text.trim().is_empty()).then_some(text))
}

fn decode_jni_named_bytes(
    env: &Env<'_>,
    name: &JString<'_>,
    data: &JByteArray<'_>,
) -> jni::errors::Result<(String, Vec<u8>)> {
    let file_name = if name.is_null() {
        "Untitled.md".to_owned()
    } else {
        name.try_to_string(env)?
    };
    let bytes = if data.is_null() {
        Vec::new()
    } else {
        env.convert_byte_array(data)?
    };
    Ok((file_name, bytes))
}

/// Delivers file bytes and optional SAF URI picked via `ACTION_OPEN_DOCUMENT`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnFilePicked<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    request_id: jlong,
    name: JString<'local>,
    data: JByteArray<'local>,
    uri: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let (file_name, bytes) = decode_jni_named_bytes(env, &name, &data)?;
            let uri_opt = decode_optional_jstring(env, &uri)?;
            deliver_picked_file_with_uri(request_id.max(0) as u64, file_name, bytes, uri_opt);
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

/// Delivers external file bytes and optional URI opened via `Intent.ACTION_VIEW` / `ACTION_SEND`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnExternalBytes<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    name: JString<'local>,
    data: JByteArray<'local>,
    uri: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let (file_name, bytes) = decode_jni_named_bytes(env, &name, &data)?;
            let uri_opt = decode_optional_jstring(env, &uri)?;
            deliver_external_bytes_with_uri(file_name, bytes, uri_opt);
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

/// Delivers the completion outcome of an asynchronous Android SAF document save.
///
/// `status_code` follows `MainActivity.HOST_SAVE_*` (`0` = written, `1` = fallback to Save As,
/// `2` = cancelled, `3` or any other value = failed).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnHostSaveResult<
    'local,
>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    doc_id: jlong,
    doc_version: jlong,
    status_code: jint,
    uri: JString<'local>,
    display_name: JString<'local>,
    error_msg: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let uri_opt = decode_optional_jstring(env, &uri)?;
            let name_opt = decode_optional_jstring(env, &display_name)?;
            let err_opt = decode_optional_jstring(env, &error_msg)?;
            let outcome = match status_code {
                HOST_SAVE_WRITTEN => HostSaveOutcome::Written {
                    host_uri: uri_opt.as_deref().and_then(HostDocumentUri::parse),
                    display_name: name_opt,
                },
                HOST_SAVE_FALLBACK_SAVE_AS => HostSaveOutcome::FallbackToSaveAs,
                HOST_SAVE_CANCELLED => HostSaveOutcome::Cancelled,
                _ => HostSaveOutcome::Failed(
                    err_opt.unwrap_or_else(|| "Unknown storage write error".to_owned()),
                ),
            };
            deliver_host_save_completed(
                doc_id.max(0) as u64,
                doc_version.max(0) as u64,
                outcome,
            );
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

/// Delivers an OAuth callback URL from a deep link intent or the native auth-sheet `WebView`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnOAuthCallbackUrl<
    'local,
>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    url: JString<'local>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            if !url.is_null() {
                let url_str = url.try_to_string(env)?;
                deliver_oauth_callback_url(url_str);
            }
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

/// Notifies Folio that the native Android OAuth auth-sheet dialog was cancelled or dismissed
/// before a redirect callback URL arrived.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnOAuthAuthSheetCancelled<
    'local,
>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    deliver_oauth_auth_sheet_cancelled();
}

/// Delivers live Android system night-mode changes to Folio.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_alexispurslane_folio_MainActivity_nativeOnSystemAppearanceChanged<
    'local,
>(
    _unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    is_dark: jboolean,
) {
    deliver_system_appearance(if is_dark {
        SystemAppearance::Dark
    } else {
        SystemAppearance::Light
    });
}
