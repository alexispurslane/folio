# Writing ergonomics, bounded 1-second autosave, and OLED Black theme

## Decisions settled with the user

All five open forks follow Design A:

1. Autosave deadline uses a bounded 1-second crash-loss window (`CRASH_LOSS_BOUND_MS = 1_000`) with an explicit I/O margin: `AUTOSAVE_FLUSH_DELAY_MS = 800` and `AUTOSAVE_IO_BUDGET_MS = 200` (`deadline = oldest_unautosaved_edit_ms + 800`, with sticky `next_oldest_unautosaved_ms` for mid-flush edits). All edits within that window coalesce into one atomic write that completes before `oldest_unautosaved_edit_ms + 1_000`, so even a crash mid-flush at time `T` cannot lose any committed edit from `t <= T - 1_000 ms` while autosave is enabled.
2. Untitled (pathless) documents also autosave into the XDG cache directory (`untitled-<id>.md`), restore automatically after a crash, and delete their cache file on Save As or when the user chooses `Don't Save`.
3. The cursor-anchored Unicode and Emoji picker opens via `Ctrl+.` globally (in both CUA and Emacs keymap modes), `C-x 8` in Emacs mode, and a Command Palette action.
4. `Ctrl+S` (Save) and `Ctrl+Shift+S` (Save As) work globally across all panels in CUA mode. In Emacs mode, `C-x C-s` saves, `C-x C-w` and `Ctrl+Shift+S` trigger Save As, and `C-s` remains forward incremental search.
5. `Ctrl+Q`, window close (CSD close button and OS close requests), and closing the last tab of a modified document open a unified `Save?` dialog. When multiple documents are modified during quit, one summary dialog lists every modified document with `Save All`, `Don't Save`, and `Cancel`.

## Architecture and boundaries

### 1. OLED Black theme and global Save / Save As shortcuts

- Extend `PaperTheme` in `crates/folio-ui/src/theme.rs` with `OledBlack` (`"OLED Black"`). Set `paper` to true black (`[0.0, 0.0, 0.0, 1.0]`), `paper_recessed` to `[0.024, 0.024, 0.028, 1.0]`, `chrome_bg` to `[0.043, 0.043, 0.048, 1.0]`, `ink` to `[0.935, 0.935, 0.940, 1.0]`, and `border` to `[0.145, 0.150, 0.165, 1.0]`. Existing luminance-based helpers (`callout_colors`, `flag_accent_color`, `entity_tag_colors`) adapt automatically.
- Route global `Ctrl+S` (CUA mode), `Ctrl+Shift+S` (CUA and Emacs modes), and `Ctrl+Q` (both modes) through `map_global_shortcut` in `crates/folio-ui/src/app/widgets.rs` so shortcuts work even when a sidebar, modal input, or search field holds focus.

### 2. Smart quotes and dashes (`folio-core` + Settings toggle)

- Add a pure contextual module `crates/folio-core/src/document/smart_typography.rs` owning smart single/double quote selection (`'` -> `‘`/`’`, `"` -> `“`/`”`) and dash conversion (`--` -> `–`, `–-` -> `—`).
- Skip automatic conversion inside non-prose blocks (`Code`, `Latex`, `DocumentMetadata`, `Divider`, `Image`, `Video`, `BibliographyEntry`) and inside protected inline syntax spans (inline code backticks `` `...` ``, inline math `$...$`, link URLs `](...)`, citation brackets `[@...]`, and `<...>` autolinks).
- Record a one-step `LastSmartReplacement` micro-token on `EditorSession` (cleared by any cursor move, non-backspace edit, or undo) so pressing `Backspace` immediately after an automatic conversion reverts the smart glyph back to straight ASCII (`'`, `"`, `--`, `---`). Typing `---`, `Backspace`, `Enter` produces a `BlockData::Divider` cleanly.
- Group `smart_quotes` and `autosave_enabled` inside `WritingBehaviorSettings` (`#[serde(flatten)]` on `AppSettings`, both defaulting to `true`) so `settings.json` stays flat and `AppSettings` stays within Clippy's `max-struct-bools = 3` limit. Expose both toggles in Settings -> Writing with stable semantic IDs (`settings-smart-quotes`, `settings-autosave`).

### 3. Cursor-anchored Unicode and Emoji picker + color emoji rendering

- Add `crates/folio-ui/src/unicode_picker.rs` holding a curated offline Unicode and Emoji catalog (~1,200+ entries across Emoji categories, typography, dashes/quotes, arrows, math, Greek, currency, box drawing, and symbols) ranked with `nucleo-matcher`, plus direct `U+XXXX` / `0xXXXX` scalar lookup for any valid Unicode codepoint.
- Add `ActiveOverlay::UnicodePicker(UnicodePickerState)` anchored to the active caret's viewport rectangle (reusing the caret positioning path used by `Autocomplete`, clamped within the window). Render an auto-focused search input (`unicode-picker-search`), a scrollable grid (`unicode-picker-grid`, `unicode-picker-popup`), and a footer showing the selected glyph, official name, and `U+XXXX` codepoint. Support 2D arrow navigation, `Enter` to insert at caret and restore editor focus, and `Escape` to dismiss.
- Extend `GlyphAtlas` in `crates/folio-typo/src/atlas.rs` and `folio-ui`'s `wgpu` glyph renderer to rasterize color emoji fonts (`CBDT`/`CBLC` and `sbix` PNG bitmaps via `skrifa::bitmap::BitmapStrikes` + `image`, and `COLR` v0/v1 vector color glyphs via `skrifa::color::ColorPainter` + `zeno`) into RGBA8 atlas tiles flagged as color glyphs (`mode = 2` in WGSL, sampled directly without ink tinting).

### 4. Bounded 1-second atomic autosave, tab dot, status bar, and `Save?` dialog

- Add one single-owner module `crates/folio-core/src/autosave.rs` (plus UI orchestration in `crates/folio-ui/src/app/autosave_ops.rs`) owning cache directory resolution (`$XDG_CACHE_HOME/folio/autosave/`), deterministic SHA-256 cache filenames (`<sha256(canonical_path)>.md` plus companion `<sha256(canonical_path)>.meta` recording the base file's SHA-256 for path-backed files, `untitled-<id>.md` for pathless drafts), atomic temp-file + `sync_all` + `rename` + parent-directory `sync_all` writes, content-hash recovery/discard checks (with mtime fallback when no `.meta` exists), and explicit erasure.
- Track per-document durability state on `OpenDocument`:
  - `Clean`: matches target file on disk (no tab dot, no autosave cache).
  - `DirtyPending { oldest_unautosaved_ms, dirty_version }`: bold primary-color circle dot (`tab-dirty-dot-{tab_id}`). Flush starts at `oldest_unautosaved_ms + 800` (`AUTOSAVE_FLUSH_DELAY_MS`), reserving `AUTOSAVE_IO_BUDGET_MS = 200` so the write finishes before `oldest_unautosaved_ms + 1_000`.
  - `Autosaving { oldest_unautosaved_ms, target_version, next_oldest_unautosaved_ms }`: primary-color dot while flushing, `"Autosaving…"` in the status bar. Mid-flush edits record a sticky `next_oldest_unautosaved_ms` (`get_or_insert(now_ms)`) so later mid-flush edits never overwrite an earlier one; when the write finishes, concurrent edits return to `DirtyPending` anchored at `next_oldest_unautosaved_ms`.
  - `Autosaved { saved_version, saved_at_ms }`: muted gray circle dot (`tab-autosaved-dot-{tab_id}`), `"Autosaved"` in the status bar while active.
- Schedule one exact one-shot Iced `Subscription::run_with(earliest_deadline_ms, autosave_deadline_stream)` sleep over a process-monotonic clock for the earliest `DirtyPending` deadline across all live open documents when `autosave_enabled` is true (zero polling wakeups during typing bursts, zero idle CPU otherwise, and `AUTOSAVE_IO_BUDGET_MS` retry backoff on write failure). Inject a virtual clock (`clock_ms`) into `FolioApp` so tests and model checking advance time deterministically without real sleeps.
- On open of path `P`: record `base_sha256 = sha256_hex(disk_bytes(P))`. If `autosave(P)` exists: when `<hash>.meta` records `base_sha256`, restore from `autosave(P)` into `Autosaved` state iff the target file's current SHA-256 still equals the recorded `base_sha256` (immune to 1-second filesystem mtime precision and backward NTP clock steps), and discard both `<hash>.md` and `<hash>.meta` if the target file changed externally; if no `.meta` sidecar exists, fall back to `autosave_mtime > file_mtime`. On boot, restore any surviving `untitled-*.md` autosaves as `Autosaved` tabs.
- On explicit Save / Save As: write target file, update `base_sha256`, delete both old and new autosave files (`.md` + `.meta`), and transition to `Clean`.
- On `Ctrl+Q`, CSD window close, OS `window::close_requests()` (`.exit_on_close_request(false)`), or closing the last tab of a dirty document (`DirtyPending`, `Autosaving`, or `Autosaved`): open `ActiveOverlay::UnsavedChangesConfirm` (`unsaved-changes-dialog`) listing all affected dirty documents.
  - `Save` / `Save All`: saves every listed document (prompting Save As for untitled docs; cancelling Save As aborts the close/quit), deletes their autosaves, and proceeds.
  - `Don't Save`: unconditionally deletes the autosave file (whether newer or older than the target file, path-backed or untitled) and proceeds.
  - `Cancel` / `Escape`: closes the dialog with zero side effects.

## Verification plan (Level 3 cumulative ladder)

Every ticket folds its full RED specifications (Level 3 reference model + oracles + Layer 2 simulator checks, Level 2 stateless PBTs, and Level 1 BDD scenarios) into that ticket before production code is written:

- Ticket 1: `PaperTheme::OledBlack` + global `Ctrl+S` / `Ctrl+Shift+S` checks in Layer 1, Layer 2, and unit tests.
- Ticket 2: `smart_quotes` setting in `ReferenceUiModel` and Layer 2, stateless PBT over arbitrary prose + inline syntax spans + Backspace revert, and BDD scenarios.
- Ticket 3: `UnicodePicker` overlay safety invariants, Layer 1 insertion + `BlockId` continuity, Layer 2 cursor popup + fuzzy search + insert flow, stateless ranking/hex PBT, and color emoji atlas tests.
- Ticket 4: Virtual clock, `autosave_enabled`, `ExternalDiskModify`, `RequestCloseTab` / `RequestQuit` dialogs, and `CrashAndRelaunch` in `ReferenceUiModel` + `oracles.rs`, proving mathematically across randomized traces that at every crash time `T` (with autosave enabled), every edit from `t <= T - 1_000 ms` is recovered intact, `Don't Save` always erases the cache, and newer external disk files discard older caches.
- Final stage (after all 4 tickets are green): Tier 3 headless Sway visual QA across themes (including OLED Black), Unicode/Emoji picker, color emoji canvas rendering, tab dots, status bar, and `Save?` dialog, followed by `test-hardening.md` mutation testing on all new business logic and core UI state.
