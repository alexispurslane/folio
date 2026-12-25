//! Access the clipboard.

use crate::core::clipboard::Kind;
use std::sync::Arc;
use winit::window::{Window, WindowId};

#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WASM_CLIPBOARD_CACHE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Updates the synchronous WASM clipboard shadow cache when external `paste` events or async
/// browser clipboard reads resolve.
#[cfg(target_arch = "wasm32")]
pub(crate) fn cache_wasm_clipboard_text(text: String) {
    WASM_CLIPBOARD_CACHE.with(|c| {
        *c.borrow_mut() = Some(text);
    });
}

/// Reads text asynchronously from `window.FolioPlatform.clipboardRead()` or
/// `navigator.clipboard.readText()` on `wasm32`, falling back to the in-session cache.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn read_wasm_clipboard_async() -> Option<String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;

    if let Some(win) = web_sys::window() {
        if let Ok(plat) = js_sys::Reflect::get(&win, &JsValue::from_str("FolioPlatform"))
            && plat.is_object()
            && let Ok(read_fn) = js_sys::Reflect::get(&plat, &JsValue::from_str("clipboardRead"))
            && let Ok(func) = read_fn.dyn_into::<js_sys::Function>()
            && let Ok(prom_val) = func.call0(&plat)
            && let Ok(promise) = prom_val.dyn_into::<js_sys::Promise>()
            && let Ok(val) = wasm_bindgen_futures::JsFuture::from(promise).await
            && let Some(s) = val.as_string()
            && !s.is_empty()
        {
            cache_wasm_clipboard_text(s.clone());
            return Some(s);
        }

        let nav = win.navigator();
        let clip = nav.clipboard();
        if let Ok(val) = wasm_bindgen_futures::JsFuture::from(clip.read_text()).await
            && let Some(s) = val.as_string()
            && !s.is_empty()
        {
            cache_wasm_clipboard_text(s.clone());
            return Some(s);
        }
    }
    WASM_CLIPBOARD_CACHE.with(|c| c.borrow().clone())
}

#[cfg(target_arch = "wasm32")]
fn write_wasm_clipboard(contents: String) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;

    cache_wasm_clipboard_text(contents.clone());
    let Some(win) = web_sys::window() else {
        return;
    };
    if let Ok(plat) = js_sys::Reflect::get(&win, &JsValue::from_str("FolioPlatform"))
        && plat.is_object()
        && let Ok(write_fn) = js_sys::Reflect::get(&plat, &JsValue::from_str("clipboardWrite"))
        && let Ok(func) = write_fn.dyn_into::<js_sys::Function>()
    {
        let _ = func.call1(&plat, &JsValue::from_str(&contents));
        return;
    }
    let clip = win.navigator().clipboard();
    let _ = clip.write_text(&contents);
}

/// A buffer for short-term storage and transfer within and between
/// applications.
pub struct Clipboard {
    state: State,
}

enum State {
    Connected {
        clipboard: window_clipboard::Clipboard,
        // Held until drop to satisfy the safety invariants of
        // `window_clipboard::Clipboard`.
        //
        // Note that the field ordering is load-bearing.
        #[allow(dead_code)]
        window: Arc<Window>,
    },
    #[cfg(target_arch = "wasm32")]
    Wasm {
        window: Arc<Window>,
    },
    Unavailable,
}

impl Clipboard {
    /// Creates a new [`Clipboard`] for the given window.
    pub fn connect(window: Arc<Window>) -> Clipboard {
        // SAFETY: The window handle will stay alive throughout the entire
        // lifetime of the `window_clipboard::Clipboard` because we hold
        // the `Arc<Window>` together with `State`, and enum variant fields
        // get dropped in declaration order.
        #[allow(unsafe_code)]
        let clipboard =
            unsafe { window_clipboard::Clipboard::connect(&window) };

        let state = match clipboard {
            Ok(clipboard) => State::Connected { clipboard, window },
            #[cfg(target_arch = "wasm32")]
            Err(_) => State::Wasm { window },
            #[cfg(not(target_arch = "wasm32"))]
            Err(_) => State::Unavailable,
        };

        Clipboard { state }
    }

    /// Creates a new [`Clipboard`] that isn't associated with a window.
    /// This clipboard will never contain a copied value.
    pub fn unconnected() -> Clipboard {
        Clipboard {
            state: State::Unavailable,
        }
    }

    /// Reads the current content of the [`Clipboard`] as text.
    pub fn read(&self, kind: Kind) -> Option<String> {
        match &self.state {
            State::Connected { clipboard, .. } => match kind {
                Kind::Standard => clipboard.read().ok(),
                Kind::Primary => clipboard.read_primary().and_then(Result::ok),
            },
            #[cfg(target_arch = "wasm32")]
            State::Wasm { .. } => WASM_CLIPBOARD_CACHE.with(|c| c.borrow().clone()),
            State::Unavailable => None,
        }
    }

    /// Writes the given text contents to the [`Clipboard`].
    pub fn write(&mut self, kind: Kind, contents: String) {
        match &mut self.state {
            State::Connected { clipboard, .. } => {
                let result = match kind {
                    Kind::Standard => clipboard.write(contents),
                    Kind::Primary => {
                        clipboard.write_primary(contents).unwrap_or(Ok(()))
                    }
                };

                match result {
                    Ok(()) => {}
                    Err(error) => {
                        log::warn!("error writing to clipboard: {error}");
                    }
                }
            }
            #[cfg(target_arch = "wasm32")]
            State::Wasm { .. } => {
                if matches!(kind, Kind::Standard) {
                    write_wasm_clipboard(contents);
                }
            }
            State::Unavailable => {}
        }
    }

    /// Returns the identifier of the window used to create the [`Clipboard`], if any.
    pub fn window_id(&self) -> Option<WindowId> {
        match &self.state {
            State::Connected { window, .. } => Some(window.id()),
            #[cfg(target_arch = "wasm32")]
            State::Wasm { window } => Some(window.id()),
            State::Unavailable => None,
        }
    }
}

impl crate::core::Clipboard for Clipboard {
    fn read(&self, kind: Kind) -> Option<String> {
        self.read(kind)
    }

    fn write(&mut self, kind: Kind, contents: String) {
        self.write(kind, contents);
    }
}
