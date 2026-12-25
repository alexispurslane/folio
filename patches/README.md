# Vendored patches

This directory holds Folio's vendored patches for `iced_tiny_skia 0.14.1`, `iced_wgpu 0.14.0`, and `iced_winit 0.14.1`, wired through `[patch.crates-io]` in the workspace `Cargo.toml`.

## Why `iced_wgpu 0.14.0` is patched

On WebGL2 (`#version 300 es`) under Chromium's ANGLE translator (including GrapheneOS Vanadium `WebView` and Chrome on Android devices with ARM Mali GPUs such as the Pixel 8's Mali-G715), ANGLE strips global `precision highp float` directives from fragment shaders and qualifies declarations individually. Upstream `iced_wgpu 0.14.0` uses fixed-size WGSL float and vector arrays (`array<vec4<f32>, 8>`, `array<f32, 8>`, `array<vec2<f32>, 6>`, `array<vec2<f32>, 4>`), which Naga lowers to anonymous GLSL ES 3.00 array constructor expressions (`vec4[8](...)`, `float[8](...)`). ARM Mali's shader compiler rejects unqualified float array constructor expressions in fragment shaders under OpenGL ES Shading Language 3.00 Section 4.5.4 (`S0032: no default precision defined for variable 'vec4[8]'`), causing `wgpu` pipeline creation to panic before the first frame draws.

`patches/iced_wgpu` replaces all WGSL float and vector array constructors in `src/shader/triangle/gradient.wgsl`, `src/shader/quad/gradient.wgsl`, `src/shader/blit.wgsl`, and `src/shader/image.wgsl` with direct `switch` and `vec2`/`vec4` expressions, enforced at compile time by `crates/folio-ui/webgl2_glsl_gate.rs`.

## Why `iced_winit 0.14.1` is patched

On `wasm32-unknown-unknown` (Web, offline PWA, and wrapped Android `WebView` / iOS `WKWebView`), upstream `winit 0.30.13` creates only a `<canvas tabindex="0">` and stubs `set_ime_allowed`, `set_ime_cursor_area`, and `set_ime_purpose` as no-ops, while `window_clipboard 0.5.1` returns `Unimplemented` for both `read` and `write`. As a result, mobile soft keyboards never open on tap, mobile autocorrect/swipe-to-type/CJK composition cannot inspect or replace surrounding text, and clipboard copy/paste is a no-op.

`patches/iced_winit` adds target-compiled (`#[cfg(target_arch = "wasm32")]`) support for:

| File | Modifications |
|---|---|
| `src/platform_ime.rs` | Manages a hidden DOM `<textarea id="folio-iced-ime">` positioned at Iced's active `InputMethod` caret rectangle. Focuses `#folio-iced-ime` synchronously inside user-gesture `pointerup`/`touchend` taps so iOS Safari/`WKWebView` and Android Chrome/`WebView` raise the native soft keyboard reliably. Mirrors surrounding paragraph UTF-8/UTF-16 text and selection offsets (`set_surrounding_text`) so OS autocorrect, predictive suggestion chips, swipe-to-type, voice dictation, hold-Backspace word deletion, and leading-sentinel block merges produce atomic [`SurroundingEdit`] deltas, with automatic fallback to standard `iced_core::Event`s for stock `TextInput` widgets. |
| `src/clipboard.rs` | Replaces `window_clipboard`'s `wasm32` no-op stub with an in-session synchronous shadow cache paired with `navigator.clipboard` and native Android/iOS host clipboard bridges (`window.FolioPlatform.clipboardRead` / `clipboardWrite`). |
| `src/window.rs` | Forwards `enable_ime` and `disable_ime` requests to `platform_ime::wasm::update_ime_request` on `wasm32`. |
| `src/lib.rs` | Calls `window.request_input_method` inside `AboutToWait` (not only on deferred `RedrawRequested`) so `IME_ENABLED` is up to date before user-gesture `pointerup`/`touchend` handlers return. Mounts `<canvas>` into `#folio-canvas-host` when present, suppresses false `WindowEvent::Focused(false)` blurs when DOM focus moves between `<canvas>` and `#folio-iced-ime`, drains `platform_ime` events, and resolves `clipboard::Action::Read` asynchronously on `wasm32`. |

## Why `iced_tiny_skia 0.14.1` is patched

Folio runs on CPU-only machines and virtual machines through Iced's `tiny-skia` backend, alongside its `wgpu` backend. Upstream `iced_tiny_skia 0.14.1` rebuilds full-window clip masks per draw call, runs `tiny_skia::PixmapMut::fill_path` for every UI quad and border, evicts SVG caches every frame, lacks a zero-copy path for pre-swizzled document strips, and leaves shadow halos outside partial-damage rectangles. The vendored patch fixes those correctness bugs and keeps software rendering interactive at 60 FPS.

## Removed fork: `patches/tiny-skia`

Folio previously vendored `tiny-skia 0.11.4` for a 1:1 sprite-blitter fast path in `painter.rs`. Direct clipped blitters inside `patches/iced_tiny_skia` replaced that path, so `patches/tiny-skia` was removed and `tiny-skia 0.11.4` now resolves directly from crates.io.

## Modifications by file

All changes live under `patches/iced_tiny_skia/src/`. Unlisted files (`geometry.rs`, `primitive.rs`, `settings.rs`, `window.rs`) match upstream `iced_tiny_skia 0.14.1`.

| File | Modifications |
|---|---|
| `window/compositor.rs` | Syncs `viewport.scale_factor()` onto `Renderer` via `set_scale_factor`. Tracks per-buffer `(Vec<Layer>, Color)` history in `FrameHistory` with `max_age` starting at `3`, separating back-buffer `redraw_damage` (`diff(frame[age - 1], current)`) from front-buffer `surface_damage` (`diff(frame[0], current)`) for Wayland `present_with_damage` so double-buffered strip narrowing never leaves stale pixels from the previous front buffer. Always acquires `buffer_mut()` and checks `buffer.age()` before deciding reuse, so lost or recreated buffers (`age == 0`) force a full redraw and non-composited X11 expose events still call `buffer.present()`. Coalesces overlapping and subsumed logical damage rectangles with `collapse_subsumed_damage`. |
| `engine.rs` | Replaces eager full-window clip-mask rebuilds with lazy dirty-rect `ClipMaskState`. Adds direct clipped anti-aliased solid fills (`fill_solid_clipped_quad`, `fill_clipped_rect_aa`), integer-disjoint rounded corners (`fill_rounded_corner_box`), direct solid borders (`stroke_solid_clipped_border`), 4-pixel SWAR translucent blending (`blend_swar_const_slice`), fast solid clears (`clear_rect_solid`), and clipped drop shadows (`draw_clipped_shadow`) that skip interior opaque pixels. `Engine::draw_opaque_bgra` snaps pane origin once in physical pixels, tiles matching-scale strips by exact integer offsets (preventing fractional-DPI seams), and premultiplied-blends strips with `is_opaque == false`. |
| `layer.rs` | Adds `BgraBlitSpec`, `OpaqueBgraBlit` (carrying `pane_bounds`, integer physical offsets, `source_scale`, and `is_opaque`), and `Layer::blits` for zero-copy pre-swizzled `Arc<[u32]>` document strips with `Arc::ptr_eq` equality and position-independent diffing. Drops invisible quads in `Layer::draw_quad`, expands `Layer::damage` by shadow blur halos (`quad_damage_rect`), and returns one tight union from `Layer::content_bounds`. |
| `lib.rs` | Exports `BgraBlitSpec` and `OpaqueBgraBlit`, adds `Renderer::draw_opaque_bgra`, and tracks `last_scale_factor` / `has_observed_scale()` from `viewport.scale_factor()`. Adds opaque occlusion culling (`find_opaque_cover`) in `Renderer::draw` to skip framebuffer clears and earlier layers or blits covered by an opaque quad or `is_opaque` blit. |
| `raster.rs` | Adds an axis-aligned direct-blit fast path with a bounded multi-size `ScaledVariant` cache (up to 4 scaled sizes per image ID) so split panes showing one image at two widths do not resample each frame. Uses alignment-safe `Vec<u32>` conversion from `Pixmap::data()` and returns early on zero or non-finite bounds. Sets raster TTL to 256 frames, entry cap to 64, and total pixel memory cap to 64 MiB (`RASTER_CACHE_MAX_BYTES`) in `Cache::trim`. |
| `text.rs` | Adds persistent `SwashCache`, lazy `font_system` write locking, single-lookup `GlyphCache`, and direct clipped SWAR text blitting. Uses scale-aware vertical and horizontal offscreen culling margins (`is_line_culled`, `is_glyph_culled`) so HiDPI headings and wide italics are not clipped at partial-damage edges. Enforces a hard capacity eviction in `GlyphCache::trim` down to 75% of `CAPACITY_LIMIT` (12,288 entries) when hot entries exceed 16,384. |
| `vector.rs` | Replaces 1-frame SVG eviction with a 512-frame LRU cache bounded to 256 trees and 512 rasters. Loads system fonts lazily only when `svg_bytes_use_text` detects `<text`, `<tspan`, XML-namespaced `:text` or `:tspan`, or gzipped `.svgz` magic bytes (`0x1f 0x8b`). Adds a direct clipped SWAR SVG blitter for axis-aligned draws. |

## Upgrading Iced

When bumping Iced beyond `0.14.x`, compare each modified file against the new upstream `iced_tiny_skia` release and check these items:

1. Keep `OpaqueBgraBlit` and `Renderer::draw_opaque_bgra` in `layer.rs` and `lib.rs`, or migrate Folio's `cpu_doc` strip renderer in `crates/folio-ui` to an equivalent upstream zero-copy surface primitive.
2. Upstream or re-port the correctness fixes:
   - Shadow halo expansion in `Layer::damage` and clipped shadow rendering in `engine.rs`, which prevent modal shadow stacking on partial damage.
   - Per-buffer `(Vec<Layer>, Color)` tracking in `FrameHistory`, `age == 0` recovery, and `present_with_damage` in `window/compositor.rs`.
   - Hot-cache capacity eviction in `GlyphCache::trim` and scale-aware culling margins in `text.rs`.
   - Multi-size `ScaledVariant` caching, the 64 MiB byte budget, alignment-safe pixel conversion, and the zero-size guard in `raster.rs`.
   - Detection of `.svgz` files and XML-namespaced text tags in `svg_bytes_use_text` in `vector.rs`.
3. Drop performance optimizations only after benchmarking against upstream: direct clipped quad, border, text, and SVG blitters (`engine.rs`, `text.rs`, `vector.rs`), lazy `ClipMaskState`, opaque occlusion culling (`lib.rs`), and damage coalescing (`collapse_subsumed_damage`).
4. Run `git add` on new files under `patches/` and update `cargoHash` in `flake.nix` whenever patch sources or `Cargo.lock` change.
