# Native Rust Android and iOS architecture

Date: 2026-12-25

## Goal

Ship the unmodified Folio Rust application (`crates/folio-ui` and all workspace domain crates) as a compiled native machine-code binary on Android (`aarch64-linux-android` and `x86_64-linux-android` `cdylib`) and iOS (`aarch64-apple-ios` and `aarch64-apple-ios-sim` `staticlib`), using `winit` and `wgpu` directly against the OS hardware window surface with a 3-tier Rust renderer fallback chain and thin native `InputConnection` (Android) and `UITextInput` (iOS) text-input bridges. Keep the `wasm32-unknown-unknown` target solely for Web browsers and the offline Progressive Web App (`cargo xtask build-web` and `nix build .#web`).

## Systems model and boundaries

| Boundary | Owned state and decisions | Target backends |
|---|---|---|
| `patches/iced_winit` | Window surface lifecycle (`Option<C::Surface>` across Android `Event::Suspended` and `Event::Resumed`), logical touch routing, thread-safe `SurroundingText` / `SurroundingEdit` IME queue (`PlatformImeBackend`), and `HostClipboardBackend` | Desktop (`winit` + `window_clipboard`), Web (`wasm32` DOM `<textarea>`), Android (`NativeActivity` + JNI `FolioImeView`), iOS (`UIKit` + ObjC `FolioTextInputView`) |
| `patches/iced_wgpu` + `iced_renderer::fallback` + `patches/iced_tiny_skia` | Ordered 3-tier renderer initialization and fallback with mobile adapter resolution clamping | Android: `1. Vulkan` -> `2. OpenGL ES 3.0` -> `3. iced_tiny_skia CPU` (`softbuffer` `ANativeWindow`). iOS: `1. Metal` -> `2. iced_tiny_skia CPU` (`softbuffer` `CALayer`). Web: `1. WebGPU` -> `2. WebGL2` |
| `crates/folio-ui/src/platform.rs` | Semantic platform capabilities (`uses_host_chrome`, `uses_host_file_picker`, `supports_local_desktop_browser_watcher`, `uses_virtual_ime`), `SafeInsets` (`top`, `right`, `bottom`, `left`, `ime_bottom` in logical pixels), and mobile app sandbox directory registration | Desktop POSIX, Web `WasmVfs`, Android POSIX (`Context.getFilesDir()`), iOS POSIX (`NSApplicationSupportDirectory` and `NSDocumentDirectory`) |
| `mobile/android` (`MainActivity extends NativeActivity`) | Invisible focusable `FolioImeView` implementing `BaseInputConnection` (`commitText`, `setComposingText`, `deleteSurroundingText`, `setSelection`, `getSurroundingText`), `WindowInsets` + `WindowInsets.Type.ime()`, Storage Access Framework open/save, `Intent.ACTION_VIEW`, `ClipboardManager`, `OnBackInvokedCallback`, and system bar appearance | Compiled with `javac`, `d8`, `aapt2`, `zipalign` (16 KB alignment), and `apksigner` via `cargo xtask build-android` |
| `mobile/ios` (`main.m` + `FolioIosBridge.m`) | `main()` calling `folio_ios_main()`, invisible `FolioTextInputView : UIView <UITextInput, UIKeyInput>`, `UIKeyboardWillChangeFrameNotification` + `safeAreaInsets`, `UIDocumentPickerViewController`, `UIPasteboard`, and status-bar style | Compiled and linked against `libfolio_ui.a` with `xcodebuild` on `Alexiss-Mac-Studio` via `cargo xtask build-ios` |

## Cross-compilation toolchains in `flake.nix`

1. Keep `packages.<system>.{folio, web, appimage, macos-app, release}` on `pkgs.rustPlatform` so hermetic Linux and macOS package builds and remote builders remain unchanged.
2. Add `oxalica/rust-overlay` (pinned commit, `inputs.nixpkgs.follows = "nixpkgs"`) to `devShells.<system>.default` pinned to `1.99.1`:
   - On Linux (`aleph`): include targets `wasm32-unknown-unknown`, `aarch64-linux-android`, and `x86_64-linux-android`, plus `androidenv.composeAndroidPackages` with NDK `28.2.13676358` (16 KB ELF alignment), platform `36`, build-tools `37.0.0`, `cmake`, `ninja`, `rust-bindgen`, and `libclang` (`AWS_LC_SYS_EXTERNAL_BINDGEN=1`).
   - On macOS (`Alexiss-Mac-Studio`): include targets `wasm32-unknown-unknown`, `aarch64-apple-ios`, and `aarch64-apple-ios-sim`, plus `cmake`.
3. Build mobile library artifacts with `cargo rustc -p folio-ui --lib --crate-type cdylib` (Android) and `cargo rustc -p folio-ui --lib --crate-type staticlib` (iOS) so desktop `cargo test` and `cargo clippy` keep pure `rlib` link speed.

## Verification plan

1. Tier 1 and Tier 2 RED-first specifications (`crates/folio-ui/tests/native_mobile_platform.rs` and `crates/folio-ui/tests/ui_stateful_pbt/`):
   - Verify `PlatformImeBackend` and `HostClipboardBackend` round-trip `SurroundingText`, `SurroundingEdit` (autocorrect replacement, composition preedit, block-start backspace merge, paragraph split), and clipboard reads/writes without `wasm32`.
   - Verify `SafeInsets` (`top`, `right`, `bottom`, `left`, `ime_bottom`) clamp non-negative values, shrink the active document viewport above an open soft keyboard, preserve persisted desktop panel preferences across mobile resizes, and maintain all `FolioApp::check_invariants()` contracts.
   - Verify 3-tier renderer backend ordering and `FOLIO_FORCE_RENDER_TIER` selection logic.
2. Live device and simulator verification:
   - Physical Pixel 8 (`aarch64-linux-android`, Vulkan on ARM Mali-G715) and `aleph` KVM Android Emulator (`x86_64-linux-android`).
   - `Alexiss-Mac-Studio` iOS Simulator (`aarch64-apple-ios-sim`, Metal on Apple Silicon) and `iphoneos` (`aarch64-apple-ios`) device bundle build.
3. Post-green targeted semantic mutations via `gemini-helium` (`medium`) worktree subagents on the mobile IME, `SafeInsets`, and fallback selection logic.
