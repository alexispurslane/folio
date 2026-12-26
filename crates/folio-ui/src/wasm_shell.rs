//! WebAssembly (`wasm32-unknown-unknown`) boot shell bridging `web/index.html`,
//! `folio_core::vfs::global_wasm_vfs()`, `iced_winit::platform_ime`, Android/iOS native host
//! hooks (`window.__folioHandleBackInRust`, `window.__folioOpenExternalBytes`), and `FolioApp`.

use crate::app::{WorkerEvent, run_web_app};
use crate::platform::platform_has_back_target;
use base64::Engine as _;
use folio_core::vfs::{VfsMutation, global_wasm_vfs};
use folio_spell::SpellDictionary;
use folio_typo::FontLibrary;
use std::cell::RefCell;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};

#[derive(Default)]
struct WasmShellState {
    staged_vfs: Vec<(String, Vec<u8>)>,
    staged_fonts: Vec<(String, Vec<u8>)>,
    staged_dict: Option<Vec<u8>>,
    worker_tx: Option<UnboundedSender<WorkerEvent>>,
    pending_external_opens: Vec<(String, Vec<u8>)>,
    js_closures: Vec<Box<dyn std::any::Any>>,
    launched: bool,
}

thread_local! {
    static SHELL: RefCell<WasmShellState> = RefCell::new(WasmShellState::default());
}

/// Stages one pre-hydrated IndexedDB/localStorage `(path, bytes)` entry before `launch`.
pub fn hydrate_vfs(path: &str, bytes: &[u8]) {
    SHELL.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.launched {
            let _ = global_wasm_vfs().write_bytes(std::path::Path::new(path), bytes);
        } else {
            st.staged_vfs.push((path.to_owned(), bytes.to_vec()));
        }
    });
}

/// Stages one bundled font file `(relative_name, bytes)` fetched by `web/index.html`.
pub fn register_font(name: &str, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    SHELL.with(|cell| {
        cell.borrow_mut()
            .staged_fonts
            .push((name.to_owned(), bytes.to_vec()));
    });
}

/// Stages the compiled `en.fst` spellcheck dictionary bytes fetched by `web/index.html`.
pub fn register_dict(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    SHELL.with(|cell| {
        cell.borrow_mut().staged_dict = Some(bytes.to_vec());
    });
}

/// Attaches the booted `FolioApp`'s `WorkerEvent` sender and flushes any external files opened
/// before launch completed.
pub(crate) fn attach_live_worker_sender(tx: UnboundedSender<WorkerEvent>) {
    SHELL.with(|cell| {
        let mut st = cell.borrow_mut();
        let queued = std::mem::take(&mut st.pending_external_opens);
        for (name, bytes) in queued {
            let _ = tx.send(WorkerEvent::ExternalBytesOpened {
                name,
                bytes,
                host_uri: None,
            });
        }
        st.worker_tx = Some(tx);
    });
}

fn install_vfs_flush_hook() {
    global_wasm_vfs().set_flush_hook(Some(Arc::new(|mutation| {
        let Some(win) = web_sys::window() else {
            return;
        };
        let Ok(plat) = js_sys::Reflect::get(&win, &JsValue::from_str("FolioPlatform")) else {
            return;
        };
        if !plat.is_object() {
            return;
        }
        match mutation {
            VfsMutation::Put { path, bytes } => {
                if let Ok(fn_val) = js_sys::Reflect::get(&plat, &JsValue::from_str("vfsPutFile"))
                    && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
                {
                    let arr = js_sys::Uint8Array::from(bytes.as_slice());
                    let _ = func.call2(
                        &plat,
                        &JsValue::from_str(&path.to_string_lossy()),
                        &arr,
                    );
                }
            }
            VfsMutation::Remove { path } => {
                if let Ok(fn_val) =
                    js_sys::Reflect::get(&plat, &JsValue::from_str("vfsDeleteFile"))
                    && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
                {
                    let _ = func.call1(&plat, &JsValue::from_str(&path.to_string_lossy()));
                }
            }
        }
    })));
}

fn decode_external_bytes(payload: &JsValue) -> Option<Vec<u8>> {
    if let Some(u8_arr) = payload.dyn_ref::<js_sys::Uint8Array>() {
        return Some(u8_arr.to_vec());
    }
    if let Some(b64) = payload.as_string() {
        return base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .ok();
    }
    None
}

fn install_window_bridges() {
    let Some(win) = web_sys::window() else {
        return;
    };

    let back_cb = Closure::<dyn FnMut() -> bool>::new(|| {
        if !platform_has_back_target() {
            return false;
        }
        SHELL.with(|cell| {
            if let Some(ref tx) = cell.borrow().worker_tx {
                let _ = tx.send(WorkerEvent::PlatformBackPressed);
                true
            } else {
                false
            }
        })
    });
    let _ = js_sys::Reflect::set(
        &win,
        &JsValue::from_str("__folioHandleBackInRust"),
        back_cb.as_ref(),
    );

    let open_bytes_cb = Closure::<dyn FnMut(String, JsValue)>::new(|name: String, payload: JsValue| {
        let Some(bytes) = decode_external_bytes(&payload) else {
            return;
        };
        SHELL.with(|cell| {
            let mut st = cell.borrow_mut();
            if let Some(ref tx) = st.worker_tx {
                let _ = tx.send(WorkerEvent::ExternalBytesOpened {
                    name,
                    bytes,
                    host_uri: None,
                });
            } else {
                st.pending_external_opens.push((name, bytes));
            }
        });
    });
    let _ = js_sys::Reflect::set(
        &win,
        &JsValue::from_str("__folioOpenExternalBytes"),
        open_bytes_cb.as_ref(),
    );

    SHELL.with(|cell| {
        let mut st = cell.borrow_mut();
        st.js_closures.push(Box::new(back_cb));
        st.js_closures.push(Box::new(open_bytes_cb));
    });
}

/// Completes VFS hydration, installs IndexedDB/Back/Open bridges, builds the in-memory font and
/// dictionary libraries, and launches the Iced WebGPU/WebGL2 application.
pub fn launch(initial_width: f32, initial_height: f32) -> Result<(), JsValue> {
    let (vfs_entries, font_blobs, dict_bytes) = SHELL.with(|cell| {
        let mut st = cell.borrow_mut();
        st.launched = true;
        (
            std::mem::take(&mut st.staged_vfs),
            std::mem::take(&mut st.staged_fonts),
            st.staged_dict.take(),
        )
    });

    global_wasm_vfs().hydrate_snapshot(vfs_entries);
    install_vfs_flush_hook();
    install_window_bridges();

    let fonts = FontLibrary::from_named_font_blobs(font_blobs);
    let spell_dict = Arc::new(
        dict_bytes
            .and_then(|bytes| SpellDictionary::from_fst_bytes(Arc::from(bytes)).ok())
            .unwrap_or_else(SpellDictionary::empty),
    );

    run_web_app(fonts, spell_dict, (initial_width, initial_height))
        .map_err(|err| JsValue::from_str(&format!("Folio Iced launch failed: {err}")))
}
