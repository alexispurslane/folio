//! Cross-platform surrounding-text input method and mobile DOM `<textarea>` bridge.
//!
//! On `wasm32`, `winit` creates only a `<canvas tabindex="0">` and stubs `set_ime_allowed`,
//! `set_ime_cursor_area`, and `set_ime_purpose` as no-ops. Mobile browsers, Android `WebView`,
//! and iOS `WKWebView` never raise the soft keyboard or run OS autocorrect/IME composition on a
//! bare `<canvas>`.
//!
//! This module pairs Iced's [`InputMethod`](crate::core::InputMethod) requests with a hidden
//! DOM `<textarea id="folio-iced-ime">` positioned at the active caret rectangle, focusing it
//! synchronously inside user-gesture `pointerup`/`touchend` taps and computing UTF-16/UTF-8
//! surrounding-text deltas for mobile autocorrect, predictive chips, swipe-to-type, voice
//! dictation, CJK composition, and physical keyboard shortcuts.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Surrounding paragraph text and UTF-16 selection offsets mirrored from the active editor into
/// the platform input method so mobile keyboards can perform word-level autocorrect and
/// predictive text replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurroundingText {
    /// Editable plain text of the focused block/field (without leading sentinel).
    pub text: String,
    /// Active caret offset in UTF-16 code units within `text`.
    pub cursor_utf16: usize,
    /// Selection anchor offset in UTF-16 code units within `text` (`== cursor_utf16` when collapsed).
    pub anchor_utf16: usize,
    /// Whether a preceding block exists before this block (enables a leading `\n` sentinel so
    /// soft-keyboard Backspace at offset 0 merges with the previous block).
    pub has_previous_block: bool,
}

/// Atomic surrounding-text edit emitted by a mobile keyboard, autocorrect engine, or IME.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurroundingEdit {
    /// Delete `delete_before_chars` Unicode scalar values before the current selection/caret and
    /// `delete_after_chars` scalar values after it (or replace the active selection when both are
    /// zero), then insert `text`.
    Replace {
        /// Number of Unicode `char`s before the caret/selection start to replace.
        delete_before_chars: usize,
        /// Number of Unicode `char`s after the caret/selection end to replace.
        delete_after_chars: usize,
        /// Replacement UTF-8 text committed by the input method.
        text: String,
    },
    /// Soft-keyboard Backspace deleted the leading block-boundary sentinel at offset 0.
    MergePreviousBlock,
    /// Soft-keyboard Return/Enter inserted a line/paragraph break.
    InsertBlockBreak,
}

/// Platform input-method backend implemented by mobile host shells (Android `InputConnection`,
/// iOS `UITextInput`, or headless test doubles) to receive IME visibility, caret rectangle, and
/// surrounding-text updates without depending on `wasm32`.
pub trait PlatformImeBackend: Send + Sync {
    /// Notifies the host input method whether text input is enabled and its semantic purpose.
    fn set_ime_enabled(
        &self,
        enabled: bool,
        purpose: crate::core::input_method::Purpose,
    );

    /// Updates the logical caret rectangle in window coordinates for host IME positioning.
    fn set_cursor_rect(&self, x: f32, y: f32, width: f32, height: f32);

    /// Publishes the focused editor's surrounding text, or `None` when no surrounding editor holds
    /// focus.
    fn set_surrounding_text(&self, state: Option<&SurroundingText>);

    /// Explicitly asks the host OS to raise the soft keyboard in response to a direct user tap on
    /// an active text target (for example, after the user dismissed the soft keyboard with the
    /// Android navigation-bar hide button while keeping editor focus).
    fn request_show_keyboard(&self) {}
}

#[derive(Default)]
struct PlatformImeState {
    backend: Option<Arc<dyn PlatformImeBackend>>,
    surrounding: Option<SurroundingText>,
    has_published_surrounding: bool,
    last_cursor: Option<(crate::core::Rectangle, crate::core::input_method::Purpose)>,
    notified_enabled: Option<(bool, crate::core::input_method::Purpose)>,
    notified_rect: Option<crate::core::Rectangle>,
    observer: Option<Arc<dyn Fn() + Send + Sync>>,
    pending_surrounding_edits: VecDeque<SurroundingEdit>,
    pending_core_events: VecDeque<crate::core::Event>,
    wake_redraw: Option<Arc<dyn Fn() + Send + Sync>>,
}

static IME_STATE: OnceLock<Mutex<PlatformImeState>> = OnceLock::new();
static HAS_IME_BACKEND: AtomicBool = AtomicBool::new(false);
static HAS_PENDING_CORE_EVENTS: AtomicBool = AtomicBool::new(false);

fn ime_state() -> &'static Mutex<PlatformImeState> {
    IME_STATE.get_or_init(|| Mutex::new(PlatformImeState::default()))
}

/// Registers the process-wide native [`PlatformImeBackend`].
pub fn set_ime_backend(backend: Arc<dyn PlatformImeBackend>) {
    if let Ok(mut st) = ime_state().lock() {
        st.backend = Some(backend);
        st.has_published_surrounding = false;
        st.last_cursor = None;
        st.notified_enabled = None;
        st.notified_rect = None;
        HAS_IME_BACKEND.store(true, Ordering::Release);
    }
}

/// Clears the process-wide native [`PlatformImeBackend`].
pub fn clear_ime_backend() {
    if let Ok(mut st) = ime_state().lock() {
        st.backend = None;
        st.surrounding = None;
        st.has_published_surrounding = false;
        st.last_cursor = None;
        st.notified_enabled = None;
        st.notified_rect = None;
        HAS_IME_BACKEND.store(false, Ordering::Release);
    }
}

/// Returns `true` when a native [`PlatformImeBackend`] is currently registered.
#[must_use]
pub fn has_ime_backend() -> bool {
    HAS_IME_BACKEND.load(Ordering::Acquire)
}

/// Returns `true` when `platform_ime` (native [`PlatformImeBackend`] or `wasm32` DOM bridge) is
/// the sole authority for the window's OS input method, so `winit::window::Window::set_ime_allowed`
/// must not contend with it.
#[must_use]
pub fn owns_window_ime() -> bool {
    cfg!(any(
        target_arch = "wasm32",
        target_os = "android",
        target_os = "ios"
    )) || HAS_IME_BACKEND.load(Ordering::Acquire)
}

/// Requests the registered [`PlatformImeBackend`] to raise the host soft keyboard in response to
/// an explicit user tap on an active text input or surrounding-text editor.
pub fn request_show_keyboard() {
    if HAS_IME_BACKEND.load(Ordering::Acquire) {
        let backend = ime_state().lock().ok().and_then(|st| st.backend.clone());
        if let Some(backend) = backend {
            backend.request_show_keyboard();
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = wasm::focus_if_enabled();
    }
}

/// Applies a frame's [`crate::core::InputMethod`] outcome from `UserInterface` to the active
/// platform input-method bridge.
pub fn apply_input_method_request(input_method: &crate::core::InputMethod) {
    match input_method {
        crate::core::InputMethod::Disabled => notify_ime_enabled(false, None),
        crate::core::InputMethod::Enabled {
            cursor, purpose, ..
        } => notify_ime_enabled(true, Some((*cursor, *purpose))),
    }
}

/// Returns the latest cached [`SurroundingText`] snapshot published by the active editor.
#[must_use]
pub fn latest_surrounding_text() -> Option<SurroundingText> {
    ime_state()
        .lock()
        .ok()
        .and_then(|st| st.surrounding.clone())
}

/// Enqueues a [`SurroundingEdit`] emitted by a native or web input method and wakes observers.
pub fn push_surrounding_edit(edit: SurroundingEdit) {
    let (observer, wake) = match ime_state().lock() {
        Ok(mut st) => {
            st.pending_surrounding_edits.push_back(edit);
            (st.observer.clone(), st.wake_redraw.clone())
        }
        Err(_) => (None, None),
    };
    if let Some(obs) = observer {
        obs();
    }
    if let Some(wake) = wake {
        wake();
    }
    #[cfg(target_arch = "wasm32")]
    wasm::wake_redraw();
}

/// Enqueues an `iced_core::Event` (such as IME `Preedit` or `Commit`) emitted by a host input
/// method so the event loop drains it into the active user interface.
pub fn push_core_event(event: crate::core::Event) {
    let wake = match ime_state().lock() {
        Ok(mut st) => {
            st.pending_core_events.push_back(event);
            HAS_PENDING_CORE_EVENTS.store(true, Ordering::Release);
            st.wake_redraw.clone()
        }
        Err(_) => None,
    };
    if let Some(wake) = wake {
        wake();
    }
    #[cfg(target_arch = "wasm32")]
    wasm::wake_redraw();
}

/// Drains all queued `iced_core::Event` items pushed by the platform input method.
#[must_use]
pub fn take_pending_core_events() -> Vec<crate::core::Event> {
    if !HAS_PENDING_CORE_EVENTS.load(Ordering::Acquire) {
        return Vec::new();
    }
    match ime_state().lock() {
        Ok(mut st) => {
            HAS_PENDING_CORE_EVENTS.store(false, Ordering::Release);
            st.pending_core_events.drain(..).collect()
        }
        Err(_) => Vec::new(),
    }
}

/// Publishes the focused custom editor's surrounding text to the platform input method, or
/// passes `None` when a standard non-surrounding widget (such as `TextInput`) or no editor holds
/// focus.
pub fn set_surrounding_text(surrounding: Option<SurroundingText>) {
    let backend = match ime_state().lock() {
        Ok(mut st) => {
            if st.has_published_surrounding && st.surrounding == surrounding {
                None
            } else {
                st.has_published_surrounding = true;
                st.surrounding = surrounding.clone();
                st.backend.clone()
            }
        }
        Err(_) => None,
    };
    if let Some(backend) = backend {
        backend.set_surrounding_text(surrounding.as_ref());
    }
    #[cfg(target_arch = "wasm32")]
    wasm::set_surrounding_text(surrounding);
}

/// Registers a wakeup callback invoked whenever [`SurroundingEdit`] items are queued by the
/// platform input method so the host application can drain them immediately.
pub fn set_surrounding_observer(observer: Option<Arc<dyn Fn() + Send + Sync>>) {
    if let Ok(mut st) = ime_state().lock() {
        st.observer = observer;
    }
}

/// Drains all queued [`SurroundingEdit`] mutations emitted since the previous call.
#[must_use]
pub fn take_pending_surrounding_edits() -> Vec<SurroundingEdit> {
    match ime_state().lock() {
        Ok(mut st) => st.pending_surrounding_edits.drain(..).collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn set_wake_redraw(wake: Option<Arc<dyn Fn() + Send + Sync>>) {
    if let Ok(mut st) = ime_state().lock() {
        st.wake_redraw = wake;
    }
}

pub(crate) fn notify_ime_enabled(
    enabled: bool,
    cursor: Option<(crate::core::Rectangle, crate::core::input_method::Purpose)>,
) {
    if HAS_IME_BACKEND.load(Ordering::Acquire) {
        let dispatch = ime_state().lock().ok().and_then(|mut st| {
            let backend = st.backend.clone()?;
            if enabled && let Some(cur) = cursor {
                st.last_cursor = Some(cur);
            }
            // When `st.surrounding.is_some()`, `FolioApp` is the single authority declaring that
            // the active document editor owns surrounding-text IME focus, even on frames where
            // `iced::widget::Stack::update` short-circuits on a captured overlay event before
            // visiting `DocumentWidget`.
            let effective_enabled = (enabled && cursor.is_some()) || st.surrounding.is_some();
            let effective_purpose = if enabled && let Some((_, purpose)) = cursor {
                purpose
            } else if effective_enabled && let Some((_, purpose)) = st.last_cursor {
                purpose
            } else {
                crate::core::input_method::Purpose::Normal
            };
            let effective_rect = if enabled && let Some((rect, _)) = cursor {
                Some(rect)
            } else if effective_enabled {
                st.last_cursor.map(|(rect, _)| rect)
            } else {
                None
            };

            let emit_enabled = (st.notified_enabled != Some((effective_enabled, effective_purpose)))
                .then(|| {
                    st.notified_enabled = Some((effective_enabled, effective_purpose));
                    (effective_enabled, effective_purpose)
                });
            let emit_rect = match effective_rect {
                Some(rect) if effective_enabled && st.notified_rect != Some(rect) => {
                    st.notified_rect = Some(rect);
                    Some(rect)
                }
                _ => None,
            };
            Some((backend, emit_enabled, emit_rect))
        });

        if let Some((backend, emit_enabled, emit_rect)) = dispatch {
            if let Some((eff_enabled, eff_purpose)) = emit_enabled {
                backend.set_ime_enabled(eff_enabled, eff_purpose);
            }
            if let Some(rect) = emit_rect {
                backend.set_cursor_rect(rect.x, rect.y, rect.width, rect.height);
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    wasm::update_ime_request(enabled, cursor);
}

#[cfg(target_arch = "wasm32")]
pub(crate) mod wasm {
    use super::{SurroundingEdit, SurroundingText};
    use crate::core::input_method::{self, Purpose};
    use crate::core::keyboard::{self, key::Named};
    use crate::core::{Event as CoreEvent, Rectangle};
    use std::cell::RefCell;
    use std::sync::Arc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen::closure::Closure;

    const IME_ELEMENT_ID: &str = "folio-iced-ime";
    const TAP_SLOP_PX: f64 = 10.0;

    struct WasmImeBridgeState {
        ime_enabled: bool,
        cursor_rect: Rectangle,
        purpose: Purpose,
        is_composing: bool,
        surrounding_mode: bool,
        has_leading_sentinel: bool,
        shadow_value: String,
        shadow_sel_start_utf16: usize,
        shadow_sel_end_utf16: usize,
        pointer_down_pos: Option<(f64, f64)>,
        pointer_exceeded_slop: bool,
        wake_redraw: Option<Arc<dyn Fn()>>,
        installed_on_canvas: bool,
        listeners: Vec<Box<dyn std::any::Any>>,
    }

    impl Default for WasmImeBridgeState {
        fn default() -> Self {
            Self {
                ime_enabled: false,
                cursor_rect: Rectangle::new(crate::core::Point::ORIGIN, crate::core::Size::new(2.0, 20.0)),
                purpose: Purpose::Normal,
                is_composing: false,
                surrounding_mode: false,
                has_leading_sentinel: false,
                shadow_value: String::from(" "),
                shadow_sel_start_utf16: 1,
                shadow_sel_end_utf16: 1,
                pointer_down_pos: None,
                pointer_exceeded_slop: false,
                wake_redraw: None,
                installed_on_canvas: false,
                listeners: Vec::new(),
            }
        }
    }

    thread_local! {
        static BRIDGE: RefCell<WasmImeBridgeState> = RefCell::new(WasmImeBridgeState::default());
    }

    pub(crate) fn wake_redraw() {
        let wake = BRIDGE.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|st| st.wake_redraw.clone())
        });
        if let Some(wake) = wake {
            wake();
        }
    }

    pub(crate) fn is_ime_element_active() -> bool {
        let Some(win) = web_sys::window() else {
            return false;
        };
        let Some(doc) = win.document() else {
            return false;
        };
        doc.active_element()
            .is_some_and(|el| el.id() == IME_ELEMENT_ID)
    }

    fn ensure_textarea() -> Option<web_sys::HtmlTextAreaElement> {
        let win = web_sys::window()?;
        let doc = win.document()?;
        if let Some(existing) = doc.get_element_by_id(IME_ELEMENT_ID) {
            return existing.dyn_into::<web_sys::HtmlTextAreaElement>().ok();
        }
        let el = doc
            .create_element("textarea")
            .ok()?
            .dyn_into::<web_sys::HtmlTextAreaElement>()
            .ok()?;
        el.set_id(IME_ELEMENT_ID);
        let _ = el.set_attribute("autocapitalize", "sentences");
        let _ = el.set_attribute("autocomplete", "on");
        let _ = el.set_attribute("autocorrect", "on");
        let _ = el.set_attribute("spellcheck", "true");
        let _ = el.set_attribute("tabindex", "-1");
        let _ = el.set_attribute(
            "style",
            "position:fixed;left:0;top:0;width:4px;height:22px;padding:0;margin:0;border:0;\
             outline:none;resize:none;overflow:hidden;opacity:0.001;color:transparent;\
             background:transparent;caret-color:transparent;font-size:16px;z-index:20;\
             pointer-events:none;",
        );
        if let Some(body) = doc.body() {
            let _ = body.append_child(&el);
        }
        Some(el)
    }

    fn focus_without_scroll(el: &web_sys::HtmlElement) {
        let opts = js_sys::Object::new();
        let _ = js_sys::Reflect::set(
            &opts,
            &JsValue::from_str("preventScroll"),
            &JsValue::TRUE,
        );
        if let Ok(focus_fn) = js_sys::Reflect::get(el, &JsValue::from_str("focus"))
            && let Ok(func) = focus_fn.dyn_into::<js_sys::Function>()
        {
            let _ = func.call1(el, &opts);
            return;
        }
        let _ = el.focus();
    }

    pub(crate) fn set_surrounding_text(surrounding: Option<SurroundingText>) {
        let Some(ta) = ensure_textarea() else {
            return;
        };
        BRIDGE.with(|cell| {
            let mut st = cell.borrow_mut();
            if st.is_composing {
                return;
            }
            match surrounding {
                Some(sur) => {
                    st.ime_enabled = true;
                    st.surrounding_mode = true;
                    let _ = ta.set_attribute("data-ime-enabled", "true");
                    sync_canvas_tabindex(true);
                    st.has_leading_sentinel = sur.has_previous_block;
                    let prefix_utf16 = usize::from(sur.has_previous_block);
                    let full = if sur.has_previous_block {
                        let mut s = String::with_capacity(sur.text.len() + 1);
                        s.push('\n');
                        s.push_str(&sur.text);
                        s
                    } else {
                        sur.text
                    };
                    let total_utf16 = full.encode_utf16().count();
                    let lo = (sur.anchor_utf16.min(sur.cursor_utf16) + prefix_utf16).min(total_utf16);
                    let hi = (sur.anchor_utf16.max(sur.cursor_utf16) + prefix_utf16).min(total_utf16);
                    if st.shadow_value != full
                        || st.shadow_sel_start_utf16 != lo
                        || st.shadow_sel_end_utf16 != hi
                    {
                        st.shadow_value = full.clone();
                        st.shadow_sel_start_utf16 = lo;
                        st.shadow_sel_end_utf16 = hi;
                        ta.set_value(&full);
                        let _ = ta.set_selection_range(lo as u32, hi as u32);
                    }
                }
                None => {
                    let was_surrounding = st.surrounding_mode;
                    st.surrounding_mode = false;
                    st.has_leading_sentinel = true;
                    reset_fallback_sentinel(&mut st, &ta);
                    if was_surrounding {
                        st.ime_enabled = false;
                        let _ = ta.set_attribute("data-ime-enabled", "false");
                        sync_canvas_tabindex(false);
                        let _ = ta.blur();
                    }
                }
            }
        });
    }

    fn reset_fallback_sentinel(st: &mut WasmImeBridgeState, ta: &web_sys::HtmlTextAreaElement) {
        st.shadow_value = String::from(" ");
        st.shadow_sel_start_utf16 = 1;
        st.shadow_sel_end_utf16 = 1;
        if ta.value() != " " {
            ta.set_value(" ");
        }
        let _ = ta.set_selection_range(1, 1);
    }

    pub(crate) fn focus_if_enabled() -> bool {
        let should_focus = BRIDGE.with(|c| c.borrow().ime_enabled);
        if !should_focus {
            return false;
        }
        if let Some(ta) = ensure_textarea() {
            let html_ta: &web_sys::HtmlElement = ta.unchecked_ref();
            focus_without_scroll(html_ta);
            return true;
        }
        false
    }

    fn sync_canvas_tabindex(ime_owns_focus: bool) {
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let Ok(Some(canvas_el)) = doc.query_selector("#folio-viewport-root canvas, body > canvas")
        else {
            return;
        };
        if ime_owns_focus {
            let _ = canvas_el.remove_attribute("tabindex");
        } else if canvas_el.get_attribute("tabindex").is_none() {
            let _ = canvas_el.set_attribute("tabindex", "0");
        }
    }

    pub(crate) fn update_ime_request(
        enabled: bool,
        cursor: Option<(Rectangle, Purpose)>,
    ) {
        let Some(ta) = ensure_textarea() else {
            return;
        };
        BRIDGE.with(|cell| {
            let mut st = cell.borrow_mut();
            // When `st.surrounding_mode` is `true`, `FolioApp` is the single authority
            // declaring that the active editor owns surrounding-text IME focus, even on
            // frames where `iced::widget::Stack::update` short-circuits on a captured
            // pointer/overlay event before visiting `DocumentWidget`.
            let active = (enabled && cursor.is_some()) || st.surrounding_mode;
            st.ime_enabled = active;
            let _ = ta.set_attribute("data-ime-enabled", if active { "true" } else { "false" });
            sync_canvas_tabindex(active);
            if let Some((rect, purpose)) = cursor {
                st.cursor_rect = rect;
                st.purpose = purpose;
                let style = ta.style();
                let _ = style.set_property("left", &format!("{:.1}px", rect.x.max(0.0)));
                let _ = style.set_property("top", &format!("{:.1}px", rect.y.max(0.0)));
                let _ = style.set_property("width", &format!("{:.1}px", rect.width.max(4.0)));
                let _ = style.set_property("height", &format!("{:.1}px", rect.height.max(18.0)));
                match purpose {
                    Purpose::Secure => {
                        let _ = ta.set_attribute("autocorrect", "off");
                        let _ = ta.set_attribute("autocapitalize", "off");
                        let _ = ta.set_attribute("autocomplete", "off");
                        let _ = ta.set_attribute("spellcheck", "false");
                    }
                    Purpose::Normal | Purpose::Terminal => {
                        let _ = ta.set_attribute("autocorrect", "on");
                        let _ = ta.set_attribute("autocapitalize", "sentences");
                        let _ = ta.set_attribute("autocomplete", "on");
                        let _ = ta.set_attribute("spellcheck", "true");
                    }
                }
            } else if !active && is_ime_element_active() {
                let _ = ta.blur();
                if let Some(doc) = web_sys::window().and_then(|w| w.document())
                    && let Ok(Some(canvas_el)) = doc.query_selector("#folio-viewport-root canvas, body > canvas")
                    && let Ok(html_canvas) = canvas_el.dyn_into::<web_sys::HtmlElement>()
                {
                    focus_without_scroll(&html_canvas);
                }
            }
        });
    }

    pub(crate) fn install_canvas_bridge(
        canvas: &web_sys::HtmlCanvasElement,
        raw_window: Arc<winit::window::Window>,
    ) {
        let Some(ta) = ensure_textarea() else {
            return;
        };
        BRIDGE.with(|cell| {
            let mut st = cell.borrow_mut();
            let wake_win = Arc::clone(&raw_window);
            st.wake_redraw = Some(Arc::new(move || {
                wake_win.request_redraw();
            }));
            if st.installed_on_canvas {
                return;
            }
            st.installed_on_canvas = true;

            // 1. Track pointer gesture slop on canvas and focus `#folio-iced-ime` inside
            // `pointerup` / `touchend` user gestures when Iced enabled `InputMethod`.
            let on_ptr_down = Closure::<dyn FnMut(web_sys::PointerEvent)>::new(
                move |ev: web_sys::PointerEvent| {
                    BRIDGE.with(|c| {
                        let mut b = c.borrow_mut();
                        b.pointer_down_pos = Some((f64::from(ev.client_x()), f64::from(ev.client_y())));
                        b.pointer_exceeded_slop = false;
                    });
                },
            );
            let _ = canvas.add_event_listener_with_callback(
                "pointerdown",
                on_ptr_down.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_ptr_down));

            let on_ptr_move = Closure::<dyn FnMut(web_sys::PointerEvent)>::new(
                move |ev: web_sys::PointerEvent| {
                    BRIDGE.with(|c| {
                        let mut b = c.borrow_mut();
                        if let Some((sx, sy)) = b.pointer_down_pos {
                            let dx = f64::from(ev.client_x()) - sx;
                            let dy = f64::from(ev.client_y()) - sy;
                            if dx.hypot(dy) > TAP_SLOP_PX {
                                b.pointer_exceeded_slop = true;
                            }
                        }
                    });
                },
            );
            let _ = canvas.add_event_listener_with_callback(
                "pointermove",
                on_ptr_move.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_ptr_move));

            let ta_for_up = ta.clone();
            let canvas_for_up: web_sys::HtmlElement = canvas.clone().unchecked_into();
            let on_ptr_up = Closure::<dyn FnMut(web_sys::PointerEvent)>::new(
                move |_ev: web_sys::PointerEvent| {
                    let (should_focus_ime, was_slop) = BRIDGE.with(|c| {
                        let mut b = c.borrow_mut();
                        let slop = b.pointer_exceeded_slop;
                        b.pointer_down_pos = None;
                        b.pointer_exceeded_slop = false;
                        (b.ime_enabled, slop)
                    });
                    if was_slop {
                        return;
                    }
                    if should_focus_ime {
                        let html_ta: &web_sys::HtmlElement = ta_for_up.unchecked_ref();
                        focus_without_scroll(html_ta);
                    } else {
                        let _ = ta_for_up.blur();
                        focus_without_scroll(&canvas_for_up);
                    }
                },
            );
            let _ = canvas.add_event_listener_with_callback(
                "pointerup",
                on_ptr_up.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_ptr_up));

            let ta_for_touchend = ta.clone();
            let on_touch_end = Closure::<dyn FnMut(web_sys::TouchEvent)>::new(
                move |_ev: web_sys::TouchEvent| {
                    let (ime_enabled, slop) = BRIDGE.with(|c| {
                        let b = c.borrow();
                        (b.ime_enabled, b.pointer_exceeded_slop)
                    });
                    if slop {
                        return;
                    }
                    if ime_enabled {
                        let html_ta: &web_sys::HtmlElement = ta_for_touchend.unchecked_ref();
                        focus_without_scroll(html_ta);
                    } else {
                        let _ = ta_for_touchend.blur();
                    }
                },
            );
            let _ = canvas.add_event_listener_with_callback(
                "touchend",
                on_touch_end.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_touch_end));

            // Prevent HTML default `mousedown` focus clearing on `<canvas>` after `touchend`
            // while `#folio-iced-ime` owns focus (HTML §6.5.3 blurs active inputs on `mousedown`
            // over non-focusable elements unless `preventDefault()` is called).
            let on_mouse_down = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(
                move |ev: web_sys::MouseEvent| {
                    let should_keep_ime = BRIDGE.with(|c| c.borrow().ime_enabled);
                    if should_keep_ime && is_ime_element_active() {
                        ev.prevent_default();
                    }
                },
            );
            let _ = canvas.add_event_listener_with_callback(
                "mousedown",
                on_mouse_down.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_mouse_down));

            // Blink / Android WebView synthesizes `mousedown -> focus(canvas) -> mouseup -> click`
            // after `touchend` on `<canvas tabindex="0">`, stealing focus back from `#folio-iced-ime`.
            // Re-focusing inside the trusted `click` user gesture restores `#folio-iced-ime` focus.
            let ta_for_click = ta.clone();
            let on_click = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(
                move |_ev: web_sys::MouseEvent| {
                    let should_focus = BRIDGE.with(|c| c.borrow().ime_enabled);
                    if should_focus {
                        let html_ta: &web_sys::HtmlElement = ta_for_click.unchecked_ref();
                        focus_without_scroll(html_ta);
                    }
                },
            );
            let _ = canvas.add_event_listener_with_callback(
                "click",
                on_click.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_click));

            // 2. IME composition lifecycle (`compositionstart`, `compositionupdate`, `compositionend`).
            let on_comp_start = Closure::<dyn FnMut(web_sys::CompositionEvent)>::new(
                move |_ev: web_sys::CompositionEvent| {
                    BRIDGE.with(|c| {
                        c.borrow_mut().is_composing = true;
                    });
                    super::push_core_event(CoreEvent::InputMethod(
                        input_method::Event::Opened,
                    ));
                },
            );
            let _ = ta.add_event_listener_with_callback(
                "compositionstart",
                on_comp_start.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_comp_start));

            let on_comp_update = Closure::<dyn FnMut(web_sys::CompositionEvent)>::new(
                move |ev: web_sys::CompositionEvent| {
                    let data = ev.data().unwrap_or_default();
                    BRIDGE.with(|c| {
                        c.borrow_mut().is_composing = true;
                    });
                    super::push_core_event(CoreEvent::InputMethod(
                        input_method::Event::Preedit(data, None),
                    ));
                },
            );
            let _ = ta.add_event_listener_with_callback(
                "compositionupdate",
                on_comp_update.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_comp_update));

            let ta_for_comp_end = ta.clone();
            let on_comp_end = Closure::<dyn FnMut(web_sys::CompositionEvent)>::new(
                move |_ev: web_sys::CompositionEvent| {
                    BRIDGE.with(|c| {
                        c.borrow_mut().is_composing = false;
                    });
                    super::push_core_event(CoreEvent::InputMethod(
                        input_method::Event::Preedit(String::new(), None),
                    ));
                    super::push_core_event(CoreEvent::InputMethod(
                        input_method::Event::Closed,
                    ));
                    process_textarea_diff(&ta_for_comp_end);
                },
            );
            let _ = ta.add_event_listener_with_callback(
                "compositionend",
                on_comp_end.as_ref().unchecked_ref(),
            );
            st.listeners.push(Box::new(on_comp_end));

            // 3. `input` event: handles mobile soft-keyboard typing, autocorrect replacements,
            // swipe-to-type, predictive suggestion chips, voice dictation, and soft-Backspace.
            let ta_for_input = ta.clone();
            let on_input = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
                let composing_event = ev
                    .dyn_ref::<web_sys::InputEvent>()
                    .is_some_and(web_sys::InputEvent::is_composing);
                let skip = BRIDGE.with(|c| c.borrow().is_composing || composing_event);
                if skip {
                    return;
                }
                process_textarea_diff(&ta_for_input);
            });
            let _ =
                ta.add_event_listener_with_callback("input", on_input.as_ref().unchecked_ref());
            st.listeners.push(Box::new(on_input));

            // 4. `keydown` on `#folio-iced-ime`: intercept navigation keys and modifier chords
            // (`Ctrl`/`Meta`/`Alt`, arrows, Tab, Escape, Enter, physical Backspace/Delete when
            // no selection/autocorrect composition is active).
            let on_keydown = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(
                move |ev: web_sys::KeyboardEvent| {
                    if ev.is_composing() || ev.key_code() == 229 {
                        return;
                    }
                    let mods = dom_modifiers(&ev);
                    let key_str = ev.key();
                    let named = match key_str.as_str() {
                        "ArrowLeft" => Some(Named::ArrowLeft),
                        "ArrowRight" => Some(Named::ArrowRight),
                        "ArrowUp" => Some(Named::ArrowUp),
                        "ArrowDown" => Some(Named::ArrowDown),
                        "Home" => Some(Named::Home),
                        "End" => Some(Named::End),
                        "PageUp" => Some(Named::PageUp),
                        "PageDown" => Some(Named::PageDown),
                        "Tab" => Some(Named::Tab),
                        "Escape" => Some(Named::Escape),
                        "Enter" => Some(Named::Enter),
                        "Backspace" => Some(Named::Backspace),
                        "Delete" => Some(Named::Delete),
                        _ => None,
                    };

                    if let Some(named_key) = named {
                        // Let browser handle Ctrl/Cmd+V natively via `paste` event.
                        ev.prevent_default();
                        push_synthetic_key(keyboard::Key::Named(named_key), mods, None);
                        return;
                    }

                    if mods.control() || mods.logo() || mods.alt() {
                        let lower = key_str.to_lowercase();
                        // Allow native browser `paste` event to fire on Ctrl/Cmd+V so async
                        // external clipboard paste delivers full contents immediately.
                        if (mods.control() || mods.logo()) && !mods.alt() && lower == "v" {
                            return;
                        }
                        ev.prevent_default();
                        let ch_smol = crate::core::SmolStr::new(&key_str);
                        push_synthetic_key(
                            keyboard::Key::Character(ch_smol.clone()),
                            mods,
                            Some(ch_smol),
                        );
                    }
                },
            );
            let _ = ta
                .add_event_listener_with_callback("keydown", on_keydown.as_ref().unchecked_ref());
            st.listeners.push(Box::new(on_keydown));

            // 5. `paste` listener on `#folio-iced-ime`: reads OS clipboard payload directly
            // from `ClipboardEvent.clipboardData` and commits it without lossy keystroke loops.
            let ta_for_paste = ta.clone();
            let on_paste = Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(
                move |ev: web_sys::ClipboardEvent| {
                    if let Some(dt) = ev.clipboard_data()
                        && let Ok(pasted) = dt.get_data("text/plain")
                        && !pasted.is_empty()
                    {
                        ev.prevent_default();
                        crate::clipboard::cache_wasm_clipboard_text(pasted.clone());
                        let surrounding_mode = BRIDGE.with(|c| {
                            let mut b = c.borrow_mut();
                            let mode = b.surrounding_mode;
                            if !mode {
                                reset_fallback_sentinel(&mut b, &ta_for_paste);
                            }
                            mode
                        });
                        if surrounding_mode {
                            super::push_surrounding_edit(SurroundingEdit::Replace {
                                delete_before_chars: 0,
                                delete_after_chars: 0,
                                text: pasted,
                            });
                        } else {
                            super::push_core_event(CoreEvent::InputMethod(
                                input_method::Event::Commit(pasted),
                            ));
                        }
                    }
                },
            );
            let _ =
                ta.add_event_listener_with_callback("paste", on_paste.as_ref().unchecked_ref());
            st.listeners.push(Box::new(on_paste));
        });
    }

    fn dom_modifiers(ev: &web_sys::KeyboardEvent) -> keyboard::Modifiers {
        let mut m = keyboard::Modifiers::empty();
        m.set(keyboard::Modifiers::SHIFT, ev.shift_key());
        m.set(keyboard::Modifiers::CTRL, ev.ctrl_key());
        m.set(keyboard::Modifiers::ALT, ev.alt_key());
        m.set(keyboard::Modifiers::LOGO, ev.meta_key());
        m
    }

    fn push_synthetic_key(
        key: keyboard::Key,
        modifiers: keyboard::Modifiers,
        text: Option<crate::core::SmolStr>,
    ) {
        super::push_core_event(CoreEvent::Keyboard(
            keyboard::Event::ModifiersChanged(modifiers),
        ));
        super::push_core_event(CoreEvent::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers,
            text,
            repeat: false,
        }));
    }

    fn utf16_to_char_idx(s: &str, target_utf16: usize) -> usize {
        let mut u16_pos = 0usize;
        let mut char_pos = 0usize;
        for ch in s.chars() {
            if u16_pos >= target_utf16 {
                break;
            }
            u16_pos += ch.len_utf16();
            char_pos += 1;
        }
        char_pos
    }

    fn process_textarea_diff(ta: &web_sys::HtmlTextAreaElement) {
        let new_val = ta.value();
        let mut core_events: Vec<CoreEvent> = Vec::new();
        let mut sur_edits: Vec<SurroundingEdit> = Vec::new();
        BRIDGE.with(|c| {
            let mut b = c.borrow_mut();
            if new_val == b.shadow_value {
                return;
            }

            if !b.surrounding_mode {
                // Fallback sentinel mode for standard Iced `TextInput` widgets (`shadow == " "`).
                if new_val.is_empty() {
                    core_events.push(named_key_event(Named::Backspace));
                } else {
                    let stripped = new_val.strip_prefix(' ').unwrap_or(&new_val);
                    if stripped == "\n" || stripped.ends_with('\n') {
                        let before_nl = stripped.trim_end_matches('\n');
                        if !before_nl.is_empty() {
                            core_events.push(CoreEvent::InputMethod(
                                input_method::Event::Commit(before_nl.to_owned()),
                            ));
                        }
                        core_events.push(named_key_event(Named::Enter));
                    } else if !stripped.is_empty() {
                        core_events.push(CoreEvent::InputMethod(
                            input_method::Event::Commit(stripped.to_owned()),
                        ));
                    }
                }
                reset_fallback_sentinel(&mut b, ta);
                return;
            }

            // Surrounding-text mode for `DocumentWidget`: handles leading `\n` block-merge
            // sentinel, `\n` block-split insertion, selection replacement, and full word-level
            // mobile autocorrect / predictive replacement (`"teh"` -> `"the "`).
            if b.has_leading_sentinel && !new_val.starts_with('\n') {
                // Leading sentinel `\n` was deleted by soft-keyboard Backspace at offset 0!
                sur_edits.push(SurroundingEdit::MergePreviousBlock);
                if !new_val.is_empty() && new_val != b.shadow_value.trim_start_matches('\n') {
                    // Restore shadow until next frame re-syncs from merged block.
                    ta.set_value(&b.shadow_value);
                }
                return;
            }

            let old_body = if b.has_leading_sentinel {
                b.shadow_value.strip_prefix('\n').unwrap_or(&b.shadow_value)
            } else {
                b.shadow_value.as_str()
            };
            let new_body = if b.has_leading_sentinel {
                new_val.strip_prefix('\n').unwrap_or(&new_val)
            } else {
                new_val.as_str()
            };

            let prefix_u16 = usize::from(b.has_leading_sentinel);
            let sel_lo_u16 = b.shadow_sel_start_utf16.saturating_sub(prefix_u16);
            let sel_hi_u16 = b.shadow_sel_end_utf16.saturating_sub(prefix_u16);

            let old_chars: Vec<char> = old_body.chars().collect();
            let new_chars: Vec<char> = new_body.chars().collect();
            let sel_lo_ch = utf16_to_char_idx(old_body, sel_lo_u16).min(old_chars.len());
            let sel_hi_ch = utf16_to_char_idx(old_body, sel_hi_u16)
                .min(old_chars.len())
                .max(sel_lo_ch);

            // Compute common prefix up to `sel_lo_ch` and common suffix after `sel_hi_ch`.
            let max_prefix = sel_lo_ch.min(new_chars.len());
            let mut common_pre = 0usize;
            while common_pre < max_prefix && old_chars[common_pre] == new_chars[common_pre] {
                common_pre += 1;
            }

            let old_tail_len = old_chars.len().saturating_sub(sel_hi_ch);
            let avail_new_tail = new_chars.len().saturating_sub(common_pre);
            let max_suffix = old_tail_len.min(avail_new_tail);
            let mut common_suf = 0usize;
            while common_suf < max_suffix
                && old_chars[old_chars.len() - 1 - common_suf]
                    == new_chars[new_chars.len() - 1 - common_suf]
            {
                common_suf += 1;
            }

            let delete_before_chars = sel_lo_ch.saturating_sub(common_pre);
            let delete_after_chars = (old_chars.len() - common_suf).saturating_sub(sel_hi_ch);
            let inserted: String = new_chars[common_pre..new_chars.len() - common_suf]
                .iter()
                .collect();

            // Update local shadow immediately so rapid back-to-back keystrokes before the next
            // `RedrawRequested` compute accurate incremental deltas.
            let new_sel_start = ta
                .selection_start()
                .ok()
                .flatten()
                .map_or(new_val.encode_utf16().count(), |v| v as usize);
            let new_sel_end = ta
                .selection_end()
                .ok()
                .flatten()
                .map_or(new_sel_start, |v| v as usize);
            b.shadow_value = new_val;
            b.shadow_sel_start_utf16 = new_sel_start;
            b.shadow_sel_end_utf16 = new_sel_end;

            if delete_before_chars == 0 && delete_after_chars == 0 && inserted == "\n" {
                sur_edits.push(SurroundingEdit::InsertBlockBreak);
            } else if inserted.contains('\n') {
                let mut first = true;
                for seg in inserted.split('\n') {
                    if first {
                        first = false;
                        if delete_before_chars > 0 || delete_after_chars > 0 || !seg.is_empty() {
                            sur_edits.push(SurroundingEdit::Replace {
                                delete_before_chars,
                                delete_after_chars,
                                text: seg.to_owned(),
                            });
                        }
                    } else {
                        sur_edits.push(SurroundingEdit::InsertBlockBreak);
                        if !seg.is_empty() {
                            sur_edits.push(SurroundingEdit::Replace {
                                delete_before_chars: 0,
                                delete_after_chars: 0,
                                text: seg.to_owned(),
                            });
                        }
                    }
                }
            } else {
                sur_edits.push(SurroundingEdit::Replace {
                    delete_before_chars,
                    delete_after_chars,
                    text: inserted,
                });
            }
        });

        for ev in core_events {
            super::push_core_event(ev);
        }
        for edit in sur_edits {
            super::push_surrounding_edit(edit);
        }
    }

    fn named_key_event(named: Named) -> CoreEvent {
        let key = keyboard::Key::Named(named);
        CoreEvent::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        })
    }
}
