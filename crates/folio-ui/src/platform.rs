//! Unified cross-platform boundary (`not(wasm32)` native desktop vs `wasm32` Web/PWA/Mobile).
//!
//! Centralizes monotonic and wall-clock time, async sleep, background work execution, virtual
//! filesystem roots, external URL opening, theme background sync, and browser/mobile file pickers
//! so the rest of `folio-ui` stays free of scattered platform checks.

use crate::theme::PaperTheme;
use std::path::{Path, PathBuf};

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

/// Returns `true` when compiled for the Web/PWA/Mobile `wasm32` target (non-CSD edge-to-edge UI).
#[must_use]
pub const fn is_web_platform() -> bool {
    cfg!(target_arch = "wasm32")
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

/// Publishes the active theme background color and darkness flag to the host shell
/// (`window.FolioPlatform.setThemeBackground(hex, isDark)` on `wasm32`; no-op on native).
pub fn notify_platform_theme(theme: PaperTheme) {
    #[cfg(target_arch = "wasm32")]
    {
        let (hex, is_dark) = theme_background_spec(theme);
        wasm_bridge::notify_theme_background(&hex, is_dark);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = theme;
}

/// Updates the host shell's synchronous Back-target mirror so Android's `window.__folioBackPressed`
/// can decide immediately whether Folio owns the Back gesture.
pub fn set_platform_has_back_target(has_target: bool) {
    #[cfg(target_arch = "wasm32")]
    wasm_bridge::set_has_back_target(has_target);

    #[cfg(not(target_arch = "wasm32"))]
    let _ = has_target;
}

/// Reads the host shell's mirrored Back-target flag on `wasm32`.
#[cfg(target_arch = "wasm32")]
#[must_use]
pub(crate) fn platform_has_back_target() -> bool {
    wasm_bridge::has_back_target()
}

/// Sanitizes an arbitrary filename or path into a safe single-segment leaf path strictly under
/// [`WASM_FILES_DIR`] (`/folio/files/<name>`).
#[must_use]
pub fn wasm_vfs_document_path(raw_name: &str) -> PathBuf {
    let tail = raw_name
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or("");
    let cleaned: String = tail
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .collect();
    let trimmed = cleaned.trim();
    let safe_leaf = if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "Untitled.md"
    } else {
        trimmed
    };
    Path::new(WASM_FILES_DIR).join(safe_leaf)
}

/// Resolves the platform configuration directory (`dirs::config_dir` on native, `/folio` on `wasm32`).
#[must_use]
pub fn default_config_dir() -> Option<PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::config_dir().map(|d| d.join("folio"))
    }
    #[cfg(target_arch = "wasm32")]
    {
        Some(PathBuf::from("/folio"))
    }
}

/// Resolves the platform local-data directory (`dirs::data_local_dir/folio` on native,
/// `/folio/data` on `wasm32`).
#[must_use]
pub fn default_data_dir() -> PathBuf {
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

/// Resolves the platform cache directory (`dirs::cache_dir/folio` on native,
/// `/folio/cache` on `wasm32`).
#[must_use]
pub fn default_cache_dir() -> PathBuf {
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

/// Opens an external URL in the user's browser (`open` / `xdg-open` on native;
/// `window.open(url, "_blank")` on `wasm32`).
pub fn open_url_in_browser(url: &str) {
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

/// Opens a local directory or file in the OS file manager on desktop platforms (no-op on `wasm32`).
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

/// Triggers the browser/mobile file open picker (`window.FolioPlatform.pickFileToOpen`) on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub async fn pick_file_to_open_async(accept: &str) -> Option<(String, Vec<u8>)> {
    wasm_bridge::pick_file_to_open(accept).await
}

/// Triggers the browser/mobile save or export flow (`window.FolioPlatform.saveOrExportBytes`) on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub fn trigger_save_or_export_bytes(suggested_name: String, mime_type: String, bytes: Vec<u8>) {
    wasm_bindgen_futures::spawn_local(async move {
        let _ = wasm_bridge::save_or_export_bytes(&suggested_name, &mime_type, &bytes).await;
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_bridge {
    use std::sync::atomic::{AtomicBool, Ordering};
    use wasm_bindgen::{JsCast, JsValue};

    static HAS_BACK_TARGET: AtomicBool = AtomicBool::new(false);

    pub(super) fn set_has_back_target(has_target: bool) {
        HAS_BACK_TARGET.store(has_target, Ordering::Release);
    }

    pub(super) fn has_back_target() -> bool {
        HAS_BACK_TARGET.load(Ordering::Acquire)
    }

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
