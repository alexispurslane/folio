# Pure Iced State Refactor, Typed Worker Event Stream, and DocumentWidget Messaging Benchmark

Date: 2026-12-11
Status: Approved by user

## Problem Statement

An audit of Folio's application state (`crates/folio-ui/src/app/mod.rs`) revealed three architectural problems and one open performance question:

1. **Unchecked overlay mutual exclusion**: `FolioApp` stores 12 dismissable overlays and popups plus 2 active drags as separate `Option<...>` and boolean fields across `FolioApp` and `ChromeState`. Guard chains (`has_dismissable_overlay`, `dismiss_top_overlay`, `dismiss_all_modals_and_popups`, `modal_open`, `view_pane_drag_gripper`, `active_selection_for_toolbar`) repeat 10 to 13 `||` checks by hand and drift whenever a new overlay is added.
2. **Flat 78-field root struct with stored settings copies**: `FolioApp` holds 78 flat fields mixing persisted user preferences (18 fields duplicated from `AppSettings`), workspace maps, media caches, citation browser state, hover state, and test hooks.
3. **Timer polling instead of event-driven worker delivery**: `FolioApp::subscription()` polls `SpellWorker`, `SearchWorker`, `CitationWorker`, `HeightConvergenceWorker`, background favicons, and `DocumentWidget::draw()` layout epochs on 30 ms and 75 ms `time::every` timers (`Message::ConvergenceTick`), relying on revision watermarks (`last_spell_revision`, `last_search_revision`, `last_citation_revision`) and shared mutex queues (`pending_bg_favicons`).
4. **Unmeasured hot-path trade-off**: `DocumentWidget::update` currently mutates `LiveTabModel` (`Arc<Mutex<LiveTabModel>>`) and `SharedDocument` directly on keystrokes to avoid per-keystroke Iced `Message -> update() -> view() -> Tree::diff() -> layout()` overhead, without measured latency numbers across document sizes.

## Architecture and Ticket Plan

All four tickets follow the cumulative verification ladder in `AGENTS.md` and `test-driven-development` (Level 1 deterministic unit regressions, Level 2 differential/recalculation checks where applicable, Level 3 stateful Layer 1 and Layer 2 PBT, zero `#[allow(...)]`, zero clippy warnings, and passing `folio-ui/build.rs` 1,500-line and 80-token clone gates).

### Ticket 1: Unify Mutually Exclusive Overlays and Drags into `ActiveOverlay` and `ActiveDrag`

Make simultaneous overlays and simultaneous drags unrepresentable in Rust:

- Introduce `ActiveOverlay` (default `None`) holding all 12 mutually exclusive dismissable overlays:
  - `None`
  - `Settings` (remembers active `SettingsTab` on `ChromeState::settings_tab` so reopening Settings restores the last tab)
  - `FileMenu(FileMenuSubmenu)`
  - `CommandPalette(palette_view::CommandPaletteState)`
  - `CitationEditor(CitationEditorState)`
  - `KillRingPicker(KillRingPickerState)`
  - `ContextMenu(ContextMenuState)`
  - `InsertPicker(InsertPickerState)`
  - `BlockMenu(BlockMenuState)`
  - `BlockExportMenu(block_export::BlockExportMenuState)`
  - `Autocomplete(AutocompleteState)`
  - `CommentEditor(margin_comments::CommentEditorState)`
  - `SelectionLinkEditor { url: String }`
- Introduce `ActiveDrag` (default `None`) holding mutually exclusive drags:
  - `None`
  - `Tab(DraggedTab)`
  - `Block(BlockDragState)`
- Remove `ActiveChromeOverlay`, `ChromeState::active_overlay`, `ChromeState::file_menu_sub`, `SelectionToolbarState`, and the 12 individual `Option<...>` overlay/drag fields from `FolioApp`.
- Add clean single-owner query and transition methods on `ActiveOverlay` / `FolioApp` (`open_overlay`, `dismiss_overlay`, `is_blocking_editor_input`, `is_blocking_hover_chrome`, `is_blocking_selection_toolbar`, `has_dismissable_overlay`). Opening a new overlay replaces any existing overlay by construction and clears active hover targets.
- Preserve fixed positional slots in `titlebar.rs` and `workspace_view.rs` `stack![]` layouts so Iced `Tree::diff` never shifts widget tree indices or wipes focused popup inputs across `ShiftHeldChanged` or hover changes.
- Verify with Level 1 unit tests for exclusivity/dismissal + full Layer 1 and Layer 2 `ui_stateful_pbt`.

### Ticket 2: Group `FolioApp` into Cohesive Sub-Structs with Single-Authority `AppSettings`

Shrink `FolioApp` from 78 flat fields to ~16 cohesive stocks and remove stored settings copies:

- Store one authoritative `pub settings: AppSettings` on `FolioApp` plus a synchronized `typo: TypographyConfig` cache (or derive/sync `typo` exclusively through `apply_typography_change` and `AppSettings::to_typography_config()`), removing the 18 duplicated settings fields (`theme`, `raster_mode`, `focus_dimming`, `typewriter_scroll`, `show_status_bar`, `keymap_mode`, `citation_style`, `placement`, `spellcheck_enabled`, `ghost_min_chars`, `recent_files`, `document_citations`, `palette_usage`, `block_type_usage`, `author_profile`, etc.). Keep `ChromeState` sidebar/drawer visibility synchronized with `settings.panels` / `settings.left_drawer_tab` / `settings.right_drawer_tab` through one helper.
- Group the remaining cohesive stocks into focused sub-structs:
  - `hover: HoverState` (`drop`, `block`, `citation`, `link`, `margin_comment`)
  - `media: MediaState` (`image_cache`, `last_images_epoch`, `video_cache`, `video_players`, `font_preview_cache`, `metadata_abstracts`)
  - `citations_ui: CitationsUiState` (`store`, `store_writer`, `search_index`, `_firefox_watcher`, `http_client`, `favicon_client`, `cloud_sync`, `favicon_handles`, `favicon_fetching`, `favicon_missing`, `library_filter`, `bookmarks_query`, `bookmarks_page`, `bookmarks_page_hits`)
  - `doc_map: DocMapState` (`source`, `key`, `match_revision`)
  - `spelling: SpellingUiState` (`personal_dict`, `session_ignore_words`, `focused_issue_idx`, `focused_issue`)
  - `input: InputState` (`focused_editor_pane`, `shift_held`, `active_prefix`, `active_isearch`)
  - `test_hooks: TestHooks` (`palette_clock_override`, `today_ymd_override`, `external_opener`)
- Keep core top-level stocks directly on `FolioApp`: `workspace`, `documents`, `tab_models`, `next_doc_id`, `services`, `settings`, `typo`, `settings_path`, `chrome`, `overlay`, `drag`, `hover`, `search`, `spelling`, `doc_map`, `media`, `citations_ui`, `input`, `test_hooks`, `words_typed_today`, `status_toast` (and worker channel fields updated in Ticket 3).
- Preserve all public inspection/test contracts (`FolioUiSnapshot`, `app.inspect_ui_state()`, public methods) and keep every production file under 1,500 lines with zero 80-token clones.

### Ticket 3: Replace `ConvergenceTick` Polling with Typed `WorkerEvent` Stream via `Subscription::run_with`

Eliminate the 30 ms and 75 ms `time::every` polling timers and revision-counter polling:

- Define a typed `WorkerEvent` enum in `folio-ui`:
  - `WritebackReady` (sent when `DocumentIndexHub` receives a `TreeWriteback` from `HeightConvergenceWorker` or `CitationWorker`)
  - `CitationsUpdated { doc_id: u64, labels_changed: bool }` (sent by `CitationWorker` on publish)
  - `SpellUpdated { doc_id: u64, revision: u64 }` (sent by `SpellWorker` on publish)
  - `SearchUpdated { revision: u64 }` (sent by `SearchWorker` on scan or `Replace All` publish)
  - `FaviconReady { domain: String, bytes: Vec<u8> }` (sent directly by background favicon tasks, deleting `pending_bg_favicons` and `has_pending_bg_favicons`)
  - `LayoutEpochChanged { epoch: u64 }` (sent when `DocumentWidget::draw()` increments `images_layout_epoch`, waking `FolioApp::update()` without a 30 ms timer)
- Add lightweight optional notification callbacks (`Arc<dyn Fn(...) + Send + Sync>`) to `DocumentIndexHub` (writeback arrival), `SpellWorker` (publish), `SearchWorker` (publish), and `CitationWorker` (publish, extending `CitationWorkerHooks`) so worker crates stay free of Iced dependencies while pushing typed `WorkerEvent`s directly into a `tokio::sync::mpsc::UnboundedSender<WorkerEvent>`.
- Wire the receiver into `FolioApp::subscription()` via `Subscription::run_with` using an instance-unique `u64` subscription ID and burst coalescing (draining immediately ready duplicates via `try_recv` before yielding so bursts do not flood `update()`).
- Delete `Message::ConvergenceTick`, `last_spell_revision`, `last_search_revision`, `last_citation_revision`, `pending_bg_favicons`, `has_pending_bg_favicons`, and the 30 ms / 75 ms `time::every` subscriptions.
- Route `flush_background_workers_sync()` in headless tests through the exact same `WorkerEvent` receiver (`try_recv` -> `self.update(Message::Worker(ev))`) so Layer 1 and Layer 2 PBT exercise the real production event path deterministically.
- Verify with unit tests proving every worker source wakes and delivers typed `WorkerEvent`s with zero timer subscription, plus full workspace tests and 48-case PBT soak.

### Ticket 4: Benchmark `DocumentWidget` Message-Routed Keystroke Latency (Headless + Sway A/B)

Measure the true cost of moving `DocumentWidget` typing from direct `Arc<Mutex<LiveTabModel>>` mutation to pure Iced `Message -> FolioApp::update() -> view() -> Tree::diff() -> layout()`:

- Add a temporary opt-in runtime switch (`FOLIO_MESSAGE_TYPING=1`) that routes `DocumentWidget` keystroke handling via a `Message::Document(DocumentSignal::KeyStroke { pane_id, stroke })` through `FolioApp::update()` instead of mutating `LiveTabModel` / `DocumentBuffer` inside `DocumentWidget::update`.
- Build a release-mode headless benchmark comparing direct editing vs message-routed editing (`update + view + Tree::diff + layout`) across three document scales:
  - Small (10 blocks)
  - Medium (500 blocks)
  - Large (200k words / ~14M chars)
  Measure p50, p95, and p99 latencies in microseconds and percentage of 60 Hz (16.67 ms), 120 Hz (8.33 ms), and 240 Hz (4.17 ms) frame budgets.
- Run an A/B timing comparison in headless Sway on `aleph` with `FOLIO_MESSAGE_TYPING=0` vs `FOLIO_MESSAGE_TYPING=1` on real rendered GPU frames (`folio` release binary) to capture real end-to-end keystroke frame-time overhead.
- Report both headless and Sway numbers with visual charts so the user can decide based on real data whether to switch `DocumentWidget` to pure Iced messaging or keep direct mutation.
