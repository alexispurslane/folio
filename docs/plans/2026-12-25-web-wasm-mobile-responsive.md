# Cross-platform Web (WASM WebGPU/WebGL2), PWA, Mobile Wrappers, and Responsive UI

## Goal

Ship the entire Folio Rust application (`folio-core`, `folio-typo`, `folio-spell`, `folio-cite`, `folio-integrations`, `folio-ui`) across desktop, web (`wasm32-unknown-unknown` with WebGPU primary rendering and automatic WebGL2 fallback), offline-capable PWA, and wrapped Android (`.apk`) and iOS (`.app`) packages, using one shared Iced UI that fluidly adapts from `1380x900` desktop monitors down to `320 px` portrait and `360 px`-tall landscape mobile viewports.

## Systems model: stocks, boundaries, and flows

```mermaid
flowchart TD
    subgraph RustApp["Single Rust Codebase (folio-core / typo / spell / cite / integrations / ui)"]
        Doc["DocumentBuffer + DocumentIndexHub"]
        Workers["DocIndexSubscriber Workers\n(Spell, Search, Cite, Height, Entity, Script)"]
        Resp["ResponsiveMetrics(window_size)\nContinuous fluid layout"]
        Widget["DocumentWidget + DocumentPipeline\n(WGSL WebGPU / WebGL2)"]
    end

    subgraph PlatformSeams["Target-Compiled Platform Seams (#[cfg(target_arch = 'wasm32')])"]
        Vfs["WasmVfs (in-memory BTreeMap\nhydrated & synced with IndexedDB)"]
        Ime["patches/iced_winit DOM <textarea>\nSurrounding-text IME + Autocorrect + Clipboard"]
        Gpu["iced_wgpu wgpu + webgl\n(WebGPU -> WebGL2 fallback)"]
    end

    subgraph Shells["Delivery Targets"]
        Desktop["Native Desktop\n(Linux AppImage / macOS .app)"]
        WebPwa["Web & Offline PWA\n(manifest.webmanifest + sw.js)"]
        Android["Android Wrapper (.apk)\nWebView + SAF File Bridge + WindowInsets"]
        Ios["iOS Wrapper (.app)\nWKWebView + WKURLSchemeHandler + DocumentPicker"]
    end

    Doc --> Workers
    Workers --> Doc
    Resp --> Widget
    Widget --> Gpu
    Widget <--> Ime
    Doc <--> Vfs
    Desktop --- RustApp
    PlatformSeams --> WebPwa
    PlatformSeams --> Android
    PlatformSeams --> Ios
```

### Authoritative boundaries

| Boundary | Responsibility | Desktop (`not(wasm32)`) | Web / PWA / Android / iOS (`wasm32`) |
|---|---|---|---|
| `folio_core::time` / `web_time` | Monotonic (`Instant`) and wall-clock (`SystemTime`) timestamps | Zero-cost `std::time` re-export | `performance.now()` and `Date.now()` via `web-time` |
| `WasmVfs` (`folio-core`) | Synchronous path-keyed byte storage for settings, personal dictionary, autosave drafts, sidecars, and opened files | Native `std::fs` atomic writes | Pre-hydrated `RwLock<BTreeMap<PathBuf, Vec<u8>>>` mirrored asynchronously to IndexedDB (`folio_vfs_v1`) |
| `CitationStore` (`folio-cite`) | Persistent citation, usage, writing-stats, ignore-rule, and favicon archive | `rusqlite` bundled SQLite in WAL mode | Pure-Rust transactional table store persisted to `WasmVfs` JSON (verified by differential PBT against SQLite) |
| `BlockEvalPool` & Workers | Whole-document per-block indexing and layout convergence | Multi-thread OS pool + dedicated worker threads | Single-worker inline `BlockEvalPool` + async microtask chunked worker loop sharing identical mailboxes and `EvalCancelToken`s |
| `patches/iced_winit` IME Bridge | Soft keyboard activation, IME preedit, surrounding-text autocorrect, and clipboard | Native `winit` desktop IME + `window_clipboard` | Hidden `<textarea>` positioned at `InputMethod` cursor rect, mirroring surrounding block UTF-8/UTF-16 text and selection inside user-gesture focus |
| `ResponsiveMetrics` (`folio-ui`) | Pure viewport-driven layout decisions (docked vs overlay drawers, modal/menu clamping, prose margins, stacked vs side-by-side splits) | Driven by live `window_size` (resizing desktop narrow matches mobile) | Driven by live browser / `visualViewport` size (shrinks cleanly above mobile soft keyboard and inside safe areas) |

## Verification architecture (Level 3 Spec-Driven Development)

1. **Tier 1 & Level 2 Stateless PBTs**:
   - Differential PBT comparing the pure-Rust portable `CitationStore` against SQLite `CitationStore` across arbitrary bookmark/history syncs, manual links, metadata edits, forget rules, document usages, and daily word stats.
   - Stateless PBT verifying `SurroundingTextDelta` UTF-16/UTF-8 diffing and application across arbitrary Unicode strings (ASCII, accented Latin, CJK, multi-codepoint emoji surrogate pairs).
   - Stateless PBT verifying `ResponsiveMetrics` across `280..=3840 x 240..=2160` guarantees non-negative prose width, clamped modal/menu rectangles inside viewport bounds, and exact desktop dimensions at `>= 1040x700`.
2. **Tier 2 Layer 1 (`ReferenceUiModel`) & Layer 2 (`iced_test::Simulator`)**:
   - `UiAction::ImeReplaceSurrounding` and `UiAction::ResizeWindow` in `actions.rs`, `model.rs`, and `executor.rs`, asserting `App State = ReferenceUiModel` and `block_id_oracle` continuity across autocorrect replacements and resizes.
   - Layer 2 touch interaction checks (`Event::Touch` tap, vertical pan scroll, double-tap word select, long-press selection toolbar, selection handle drag, `PopoverDropdown`, `UnifiedDocumentMap`) and multi-viewport non-clipping checks at `1280x800`, `768x1024`, `375x812`, and `800x360`.
3. **Tier 3 Live Multi-Platform QA**:
   - Live browser verification in both **WebGPU** and **`?backend=webgl` WebGL2 fallback** modes, including PWA offline service worker and mobile `<textarea>` autocorrect.
   - Live Android Emulator (`pixel`, Android 16.0 on `aleph`) APK install, touch typing, selection, and screenshots.
   - Live iOS Simulator (`iPhone 18 Pro` and `iPad` on `alexiss-mac-studio`) `Folio.app` install, touch typing, selection, and screenshots.
   - Headless Sway desktop resize QA across Paper Light, Warm Sepia, and Dark Ink.
4. **Final Hardening (`test-hardening.md`)**:
   - Delegated `gemini-helium` (`medium`, `isolation: "worktree"`) targeted semantic mutations on business logic, surrounding-text replacement, portable `CitationStore`, and Layer 1/2 model checks.
