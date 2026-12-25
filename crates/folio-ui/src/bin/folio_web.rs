//! WebAssembly (`wasm32-unknown-unknown`) binary entrypoint for Folio Web/PWA and wrapped mobile
//! builds, exporting the `folio_wasm_*` bindings consumed by `web/index.html`.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

/// Hydrates one IndexedDB/localStorage virtual file into `WasmVfs` before `folio_wasm_launch`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn folio_wasm_hydrate_vfs(path: &str, bytes: &[u8]) {
    folio_ui::wasm_shell::hydrate_vfs(path, bytes);
}

/// Registers one fetched bundled font file into Folio's in-memory `FontLibrary`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn folio_wasm_register_font(name: &str, bytes: &[u8]) {
    folio_ui::wasm_shell::register_font(name, bytes);
}

/// Registers the fetched compiled `en.fst` spellcheck dictionary.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn folio_wasm_register_dict(bytes: &[u8]) {
    folio_ui::wasm_shell::register_dict(bytes);
}

/// Launches Folio's Iced WebGPU/WebGL2 application in the host browser/WebView canvas.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn folio_wasm_launch(initial_width: f32, initial_height: f32) -> Result<(), JsValue> {
    folio_ui::wasm_shell::launch(initial_width, initial_height)
}

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    eprintln!("folio-web targets wasm32-unknown-unknown; run `cargo xtask build-web` instead.");
}
