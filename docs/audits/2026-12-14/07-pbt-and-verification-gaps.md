# Audit 7: PBT and verification gaps

Date: 2026-12-14
Scope: `crates/folio-ui/tests/ui_stateful_pbt/` (all 12 modules), `crates/folio-ui/tests/ui_state_regressions.rs`, `crates/folio-ui/tests/search_stateful_pbt.rs`, `crates/folio-ui/tests/worker_events.rs`, `crates/folio-ui/tests/autosave_and_quit.rs`, `crates/folio-ui/tests/doc_map.rs`, and read-only production counterparts in `crates/folio-ui/src/`.

## Executive summary

Folio's three-tier test architecture reaches unusually deep state coverage across document editing, split panes, citations, search, spellcheck, autosave, and screenplay blocks.
This audit found four structural weaknesses where the suite can miss real regressions or fail nondeterministically.

1. Three randomized Layer 2 interactions (`VerifyAdaptiveMetadataCard`, `InsertBlockViaEdgeBar`, and `ConvertBlockToMetadataPopup`) are dead no-ops in the live Layer 2 property test because the match arm at [layer2.rs:2094-2108](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2094) omits all three variants. They consume 6 of 52 total generator weight (11.5%) without executing a single assertion.
2. Open ticket [fol-3qak](/home/alexis/Development/folio/.tickets/fol-3qak.md:1) has two coupled root causes. In production, [workspace_view.rs:205-209](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:205) renders floating pane popovers (`BlockMenu`, `InsertPicker`, `CommentEditor`, `Autocomplete`, and `BlockExportMenu`) inside a leaf-pane container with `.clip(true)`. When three nested vertical splits shrink a leaf canvas to 43 px to 130 px inside the 800 px simulator viewport, Iced clips popover hit-testing below the pane bottom edge. On top of that, six interaction helpers in [layer2.rs](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1) and [search_stateful_pbt.rs](/home/alexis/Development/folio/crates/folio-ui/tests/search_stateful_pbt.rs:1) hardcode fixed pixel offsets (`y = 60`, `80`, `120`, `140`) without clamping to the leaf canvas height.
3. Several core oracles have common-mode or tautological shortcuts that let semantic mutants survive. `sync_model_after_autocorrect` ([executor_interactive.rs:1078-1114](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_interactive.rs:1078)) overwrites `ReferenceUiModel` block text straight from `app.inspect_ui_state()`. `block_id_oracle` ([oracles.rs:319-339](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:319)) checks only forward stability and misses duplicate or recycled `BlockId` values. `assert_render_cache_matches` ([oracles.rs:1965-2001](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1965)) compares only glyph and rect counts and ignores positions and colors. Entity rename, speaker focus, and Layer 2 HUD page counts call production helpers to compute expected values.
4. Whole durable and stateful subsystems have zero randomized Layer 1 transitions or zero interactive Layer 2 coverage. The biggest gaps are `Video` blocks, `AppUpdate` phase transitions and `skipped_update_version`, `SessionTimer` controls and live subscription accounting, non-instant `MotionClock` and Focus Veil lifecycles, `BlockExport` menus, `SelectionFormat` inline styling buttons, cross-block cut/copy/delete, publish partial-failure paths, and async `ReplaceAll` / `FixAll` cancellation.

```mermaid
flowchart LR
    Gen["Proptest Generator (actions.rs / layer2.rs)"]
    L1Exec["Layer 1 Executor (executor*.rs)"]
    Model["ReferenceUiModel (model.rs)"]
    Oracle["Layer 1 Oracles (oracles.rs)"]
    L2Dispatch["Layer 2 Proptest Dispatch (layer2.rs:2067)"]
    L2Noop["Dead No-Op Sink (_ => {} at layer2.rs:1477)"]
    App["FolioApp (production state + workers)"]
    View["FolioApp::view() + Iced Simulator (1280x800)"]

    Gen --> L1Exec
    L1Exec --> App
    L1Exec --> Model
    App -- "Tautological copy in sync_model_after_autocorrect" --> Model
    App -- "Production helpers reused in rename / focus / HUD" --> Oracle
    Model --> Oracle
    App --> Oracle
    Gen --> L2Dispatch
    L2Dispatch -- "11.5% weight dropped (3 missing arms)" --> L2Noop
    L2Dispatch -- "Hardcoded y offsets hit pane .clip(true)" --> View
    App --> View
```

## Terms and frames of reference

To keep coordinates and state categories unambiguous, this report uses one term for each quantity:

- Window viewport: the full `1280.0 x 800.0` logical pixel (`px`) rectangle passed to `iced_test::Simulator` (`SIM_VIEWPORT` at [layer2.rs:243](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:243)), with origin `(0, 0)` at the top-left of the window.
- Leaf pane bounds: the window-space rectangle of `workspace-pane-{pane_id}` rendered by `view_leaf_pane` ([workspace_view.rs:230-236](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:230)), including the 28 px top header slot (`PANE_HEADER_SLOT_HEIGHT_PX`) and 12 px Workbench bottom cap.
- Leaf canvas bounds (`cb`): the window-space rectangle of `workspace-pane-canvas-{pane_id}` ([workspace_view.rs:205-209](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:205)), which sits inside the leaf pane bounds and enforces `.clip(true)` on every child layer.
- Canvas-local coordinates: `(x, y)` offsets measured in logical pixels relative to `(cb.x, cb.y)`.
- Durable state: user or persisted application state that must survive edits, tab switches, or relaunch (classified in `AGENTS.md`).
- Ephemeral UI state: transient overlay, focus, hover, cursor, or animation state checked by stateless safety invariants rather than mirrored in `ReferenceUiModel`.
- Derived cache or worker output: computed indexes, layout frames, outlines, or formatted bibliographies checked by uncached recomputation oracles.

## Verification coverage matrix

Each row classifies one Folio feature against Layer 1 `ReferenceUiModel` transitions, differential or recalculation oracles, and Layer 2 `iced_test::Simulator` interactive coverage.

| Feature | State category | Layer 1 Model (`ReferenceUiModel` + `UiAction`) | Differential / recomputation oracle | Layer 2 View (`layer2.rs` / `search_stateful_pbt.rs`) | Primary gap |
|---|---|---|---|---|---|
| Core text editing, undo/redo, block CRUD | Durable | Full (single-block edits, multi-block delete/move, Enter/Backspace) | Full (settled blocks, annotations, forward `BlockId`) | Partial (only prose typing via `EditActiveDocAndVerifyView`) | Cross-block cut/copy/delete skipped. `BlockId` oracle misses duplicates |
| Block types (`Heading4-6`, `Callout*`, `Image`, `Table`) | Durable | Partial (`Image`/`Table` only via `RawEditLifecycle`, no `Heading4-6` or `CalloutTip`/`Important`/`Caution`) | Partial (counts and strings only) | Partial (`Quote` and Script types only) | `EDITABLE_BLOCK_TYPES` ([fixtures.rs:201](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/fixtures.rs:201)) omits 8 block types |
| `Video` blocks and `VideoPlayerAction` | Durable + ephemeral | Missing (0 actions, Enter/Backspace explicitly skip `BlockType::Video`) | Missing | Missing (unit tests only in `video_block.rs`) | Zero Layer 1 or Layer 2 coverage. 30 fps video subscription unchecked |
| `DocumentMetadata` singleton card | Durable | Full (`Insert`, `EditField`, `RefreshInferred`, destructive convert) | Full (`assert_heading_and_metadata_match`) | Dead in proptest (`VerifyAdaptiveMetadataCard` and `ConvertBlockToMetadataPopup` dropped) | Two Layer 2 variants never run in proptest. `executor.rs:1309` reads `app` snapshot to build edit |
| `BlockAnnotations` (flags, comment chains, `Alt` lines) | Durable | Partial (all 5 flags and comment CRUD, no `AddAltLine` or `CycleAltLine` actions) | Partial (autosave oracle drops annotations) | Partial (Todo and Critique only, fails in short splits per `fol-3qak`) | Autosave content check ignores flags and comments. Alt cycling absent from PBT |
| Workspace panes, splits, tabs, dirty dots | Durable | Full (`NewTab`, `SelectTab`, `CloseTab`, `DragTab`, `SwitchPane`) | Full (`assert_pane_layouts_match`, `check_internal_invariants`) | Partial (tab title selector can collide, `TabSaveState::Dirty` omits negative autosave HUD check) | Unbounded vertical split depth triggers `fol-3qak` |
| Autosave, crash recovery, Unsaved dialog | Durable | Strong (`AdvanceClockMs`, `ExternalDiskModify`, `Relaunch`, `SetAutosaveIoFailure`, `CloseTabWithChoice`, `RequestQuitWithChoice`) | Partial (`assert_autosave_file_contents_match_model` runs only on clock/toggle, drops annotations and metadata) | Partial (`AutosaveAndUnsavedDialog` tests active doc only) | Dirty-tab autosave HUD negative check missing. Crash oracle drops metadata and annotations |
| `DocumentSidecar` and ATProto/Substack publishing | Durable | Strong (account/pub sync, publish modal, sidecar persistence and migration) | Strong (`assert_document_sidecar_oracle`, `assert_integrations_state_matches_model`) | Partial (`ExerciseIntegrationsSettings`, `ExercisePublishModal` do not submit or test wizard) | Zero publish failure or partial-failure injection. `SubstackWizard` absent from Layer 1 and `open_modals` |
| `AppUpdate` state and `UpdatePopover` | Durable (`auto_check_updates`, `skipped_update_version`) + ephemeral (`UpdatePhase`) | Minimal (`ToggleAutoCheckUpdates` only, no `skipped_update_version` or phase machine) | Missing (`expected_live_subs` ignores auto-check timer, `open_modals` omits `UpdatePopover`) | Deterministic unit test only (`layer2.rs:4089`), absent from `arb_view_interaction` | Full `UpdateAction` state machine and `skipped_update_version` persistence unmodeled |
| `SessionTimer` | Ephemeral (accumulated session state + timer sub) | Missing (0 actions) | Missing (`expected_live_subs` ignores 1 s timer subscription) | Stub only (`ToggleSessionTimerPopover` opens and presses Escape immediately) | Start/Pause, presets, custom countdown, Reset, and target word/page delta untested in PBT |
| `MotionClock`, `ReduceMotion`, and Focus Veil | Durable (`reduce_motion`) + ephemeral (`MotionClock`) | Minimal (`TypoMutation::ReduceMotion` only, `instant_mode` stays `true`) | Partial (`check_invariants()` runs on frozen instant clock, `expected_live_subs` ignores frame and veil subs) | Deterministic test only (`layer2.rs:4221`) | Non-instant spring stepping, mid-flight interruption, and Focus Veil timeout/wake absent from PBT |
| `EntitiesInspector` and semantic rename | Durable (metadata entities) + ephemeral (filter, selection, modal) | Partial (`InsertEntityTag`, `CreateEntityViaAutocomplete`, `EditOrAddEntity`, `RenameCharacter`) | Weak (recomputes via production `compute_entity_index_uncached` and production rename planners) | Partial (`VerifyEntitiesInspectorTab`, `ClickUnfocusedEntityTag` bypasses `Simulator`) | Category filter pills, selection toggle, cancel edit, and occurrence jump absent from PBT |
| `FocusFilter` (speaker and flag focus) | Ephemeral | Partial (`ToggleSpeakerFocus` only, no `FocusFilter::Flags` or `StepFocusFilter`) | Common-mode (`executor_screenplay.rs:678` calls production `block_matches_focus_filter`) | Partial (`DriveSpeakerFocusPass` tests speaker only) | Flag focus filter and stepping untested. Oracle copies production predicate |
| `Screenplay` pagination and script autocomplete | Derived + ephemeral | Partial (script blocks and autocomplete tested) | Weak (`oracles.rs:1481` accepts `cached_ver <= doc_version` including `0`, Layer 2 HUD copies production math) | Partial (`OpenScriptBlockPicker` skips when `cb.height < 360`) | Stale non-empty page-break version can pass. Layer 2 HUD mirrors production code |
| Unified `DocumentMap` and Outline | Durable (`collapsed_headings`) + derived (`DocumentMapSource`, `open.headings`) | Partial (`ToggleDocumentMapSection` only, no drag reorder or scrub from map in Layer 1) | Weak (Outline check skipped above `VIRTUAL_WINDOW_BLOCK_THRESHOLD`, collapsed check verifies count only) | Partial (raw heading text `sim.find` can collide with canvas or search input) | Outline scaling cap behavior (`> VIRTUAL_WINDOW_BLOCK_THRESHOLD`) untested in PBT. `doc_map.rs` has wall-clock `< 250 ms` flake risk |
| Search and Replace (regex, smart-case, scope, ignores) | Durable (query, mode, scope, `SearchIgnoreSet`) + derived (`SearchWorker`) | Strong (`search_model.rs` independent matcher with ignores, replace, and replace-all) | Strong (`assert_search_worker_oracle_matches`) | Fragmented (`search_stateful_pbt.rs` duplicates harness and skips `assert_iced_view_reflects_app_state`) | `CancelReplaceAll` mid-flight never tested. `ReplaceFocused` reads `app.search.preview_override` directly |
| Spellcheck, personal dict, script lints, ghosts | Durable (`personal_dict`) + ephemeral (`session_ignore`, ghosts) + derived (`SpellWorker`) | Strong for dict and ignore, broken for autocorrect (`sync_model_after_autocorrect` copies `app` text into model) | Weak (`recompute_active_spell_issues` shares production checker and silently skips if dict is empty) | Minimal (drawer tab switch only, no suggestion click, add-to-dict, or Fix All in Layer 2) | Tautological autocorrect model sync. `CancelSpellFixAll` never tested |
| Citations, bibliography reconciliation, Library drawer | Durable (SQLite library, per-doc overrides) + derived (`CitationWorker`, `SharedCitationCache`) | Strong (`CiteFromLibrary`, `SaveCitationEditor`, `ForgetUrl`/`Domain`, `SetDocCitation*`) | Partial (checks library keys only, not edited title/authors, checks bib entry count only, reuses production `format_document_citations`) | Partial (search input and reset button, dropdown uses raw Y arithmetic offset) | Citation editor modal absent from Layer 2. Library metadata edits not checked in `CitationSearchIndex` |
| Render cache (`UiBlockCache` + `GlyphAtlas`) | Derived | Triggered via `should_verify_render_cache` (omits 16 mutating actions) | Weak (`assert_render_cache_matches` checks `glyph_count`, `rect_count`, and `block_rects.len()` only) | Not applicable | Position, color, and glyph identity bugs survive count-only check |
| `SelectionFormat` toolbar (Bold, Italic, Underline, Strike, Link) | Durable (markdown text) + ephemeral (`SelectionLinkEditor`) | Missing (0 actions) | Missing | Link button only (`EditSelectionLinkWithShiftAndColon`) | Bold, Italic, Underline, Strikethrough, and Unlink never tested in Layer 1 or Layer 2 |
| `BlockExport` menu (Table CSV/XLSX, Bib formats) | Ephemeral overlay + disk export | Missing (0 actions) | Missing | Missing | Zero Layer 1 or Layer 2 coverage |
| `UnicodePicker` and `KillRingPicker` | Ephemeral + `unicode_usage` durable frecency | Partial (kill ring reads `app.active_tab_kill_ring()`, `unicode_usage` unmodeled) | Partial (`rank_unicode_entries` reused in executor) | Partial (`UnicodePicker` tested, `KillRingPicker` absent from Layer 2) | `KillRingPicker` modal absent from Layer 2. `unicode_usage` and `block_type_usage` lack independent oracles |
| Typography continuous controls (`LineHeight`, `Measure`) and `SmartQuotes` | Durable | Partial (`StepLineHeight` and `StepMeasure` absent, `TEXT_SNIPPETS` has zero quotes or dashes) | Settings JSON checked on disk | Partial (`ClickTypographyControl` tests preset buttons, not continuous steppers) | `smart_quotes` transformation never fires on `TEXT_SNIPPETS`. `words_typed_today` unmodeled |
| File import/export and `FileDropped` | Durable / I/O | Missing (`Import*`, `Export*`, `FileDropped` absent from `UiAction`) | Missing | Submenu labels only | Zero Layer 1 or Layer 2 execution of import/export or file drop |

## Root-cause blueprint for fol-3qak

Open ticket [fol-3qak](/home/alexis/Development/folio/.tickets/fol-3qak.md:1) records that Layer 2 property tests fail when repeated `DragSecondTabOntoDropZone(Top | Bottom)` actions stack vertical splits deeply inside the `1280 x 800` simulator window, shrinking a leaf pane below roughly 130 px and causing synthetic click helpers to miss.

### Geometry math in the 1280 x 800 simulator window

1. The simulator window height is `800.0 px` (`SIM_VIEWPORT`, [layer2.rs:243](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:243)).
2. The outer window border (`2 px`), titlebar (`~40 px`), status bar (`~26 px`), and Workbench bottom padding (`8 px`, [titlebar.rs:134](/home/alexis/Development/folio/crates/folio-ui/src/app/titlebar.rs:134)) leave roughly `720 px` for `workspace-root`.
3. `view_pane_node` ([workspace_view.rs:51-62](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:51)) splits vertical stacks (`SplitAxis::Horizontal`) 50/50 with `spacing(8)`.
4. Three nested vertical splits on one branch yield leaf pane heights of `356 px` (depth 1), `174 px` (depth 2), and `83 px` (depth 3).
5. Each multi-pane leaf subtracts the `28.0 px` recessed header slot (`PANE_HEADER_SLOT_HEIGHT_PX`, [workspace_view.rs:105](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:105)) and the `12.0 px` Workbench bottom cap (`bottom_cap_h`, [workspace_view.rs:215](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:215)).
6. At depth 2, leaf canvas height `cb.height` is `174 - 40 = 134 px`. At depth 3, `cb.height` drops to `83 - 40 = 43 px`. Even four balanced stacked panes yield `cb.height = 134 px`, and one further split on any pane drops `cb.height` below `50 px`.

```mermaid
flowchart TD
    Split["3 vertical splits in 800 px window -> leaf pane 83 px -> canvas cb.height = 43 px"]
    ProdClip["Production workspace_view.rs:205-209 puts popups_stack inside container(layers).clip(true)"]
    PinLayout["UnclampedPin::operate returns full unclipped bounds (~460 px BlockMenu / ~170 px CommentEditor)"]
    PinUpdate["UnclampedPin::update clips event viewport to bounds.intersection(viewport) == cb"]
    SimClick["Layer 2 sim.find() picks bounds.center() below cb.y + cb.height"]
    DropEvent["Iced .clip(true) container drops click or delivers it to pane underneath"]
    Hardcode["6 Layer 2 helpers also hardcode y = 60, 80, 120, 140 without clamping to cb.height"]

    Split --> ProdClip
    ProdClip --> PinLayout
    ProdClip --> PinUpdate
    PinLayout --> SimClick
    PinUpdate --> DropEvent
    SimClick --> DropEvent
    Split --> Hardcode
    Hardcode --> DropEvent
```

### Root cause A (production): pane-local popovers are clipped by the leaf pane container

In [workspace_view.rs:195-210](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:195), `view_leaf_pane` nests `popups_stack` inside `clipped_layers`:

```rust
        let margin_comments_layer = self.view_pane_margin_comments(pane_id, active_tab_model);
        let popups_stack = self.view_pane_popups(pane_id, active_entry, active_tab_model);
        let layers = stack![
            media_stack.width(Length::Fill).height(Length::Fill),
            metadata_layer,
            margin_comments_layer,
            hover_stack.width(Length::Fill).height(Length::Fill),
            popups_stack,
        ];

        let clipped_layers = container(layers)
            .id(Id::from(format!("workspace-pane-canvas-{}", pane_id.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true);
```

where

- `margin_comments_layer` = the right-margin comment deck cards and narrow-gutter pills for `pane_id`.
- `popups_stack` = the fixed-slot stack holding `citation_slot`, `autocomplete_slot`, `insert_picker_slot`, `block_menu_slot`, `block_export_slot`, and `comment_editor_slot` ([workspace_view.rs:662-674](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:662)).
- `layers` = the combined per-pane stack of document canvas, media overlays, hover chrome, and popovers.
- `clipped_layers` = the leaf canvas container (`workspace-pane-canvas-{pane_id}`) with `.clip(true)`, whose height is `cb.height`.

Inside `UnclampedPin` ([doc_widget/mod.rs:1241-1312](/home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs:1241)):

```rust
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if layout.bounds().width <= 0.5 {
            return;
        }
        if let Some(child_layout) = layout.children().next() {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                child_layout,
                renderer,
                operation,
            );
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if let Some(clip) = bounds.intersection(viewport)
            && let Some(child_layout) = layout.children().next()
        {
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                &clip,
            );
        }
    }
```

where

- `layout.bounds()` = the leaf canvas rectangle `cb` passed down from `clipped_layers`.
- `child_layout` = the laid-out popover card (for example, `BlockMenu` at ~460 px tall, `Critique` flag submenu extending from `y = 92` to `y = 160` per [overlays.rs:659-687](/home/alexis/Development/folio/crates/folio-ui/src/app/overlays.rs:659), or `CommentEditor` at `>= 170 px` tall per [margin_comments.rs:1361](/home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs:1361)).
- `operate` = the Iced widget traversal used by `iced_test::Simulator::find` to report clickable widget bounds. It does not clip `child_layout` to `cb`.
- `clip` = `bounds.intersection(viewport)`, which restricts hit-testing and drawing inside `update` and `draw` to `cb`.

Because `view_block_menu`, `view_insert_picker`, `view_citation_autocomplete`, `view_block_export_dropdown`, and `view_margin_comment_editor` live inside `clipped_layers`, any leaf pane shorter than the popover height clips both pixels and mouse clicks.
This affects real users as well as tests: even a single 50/50 top/bottom split on a 768 px laptop screen leaves `cb.height` around `300 px`, clipping the bottom of `BlockMenu` (`Turn into -> Metadata`) and lower flag submenus.
Window-level overlays (`view_context_menu_overlay`, `view_selection_toolbar`, `view_convert_to_metadata_confirm`, `view_unicode_picker_overlay`) live at the root stack in [titlebar.rs:32-114](/home/alexis/Development/folio/crates/folio-ui/src/app/titlebar.rs:32) and do not suffer this clip.

### Root cause B (test harness): six Layer 2 helpers use unguarded coordinates or unbounded splits

| Site in test harness | Vulnerable code | Failure mode when `cb.height < 130 px` |
|---|---|---|
| [layer2.rs:1203-1251](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1203) (`run_tab_drag_interaction`) | Only guards `snap_before.panes.len() < 4` before adding a tab, and never limits vertical split depth or stops splitting an existing multi-tab pane | Repeated `Top`/`Bottom` drags shrink a leaf canvas to `43 px` and drop zones to `8.6 px` tall |
| [layer2.rs:1901-1961](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1901) (`run_flag_block_margin_comment_interaction`) | Checks only `cb.width < 220.0`, hardcodes `VisibleBlockRect { y: 56.0, height: 36.0, grip_y: 60.0 }` and `BlockGripperPress(pid, 0, 64.0, 80.0)` | `Critique` row (`y ~ 92..120`), its submenu (`y ~ 100..168`), and `MARGIN_COMMENT_INPUT_ID` (`y ~ 80..136`) extend past `cb.y + cb.height` and drop clicks |
| [layer2.rs:1624-1629](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1624) and [layer2.rs:1722-1728](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1722) (`run_link_view_interaction`) | Choice 0 and 1 use `max_ly = (cb.height - 26.0).max(8.0)` and `click_pt.y = cb.y + ly + 10.0`. Choice 2 hardcodes `window_x: cb.x + 120.0, window_y: cb.y + 120.0` | Below `cb.height = 34 px`, `link_local_rect` (`8..30`) overflows `cb`. Choice 2 clicks outside `cb` into the next pane or past the window bottom |
| [layer2.rs:517-522](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:517) (`click_focused_editor_canvas`) | Computes `max_dy = (bounds.height - 32.0).max(1.0) as usize` and `left_pad = 56.0_f32.min(bounds.width * 0.25)` | Below `32 px` height, click nears bottom border. Below `192 px` width, `left_pad < 48 px` hits the left drag-gripper zone instead of prose |
| [layer2.rs:2942-2970](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2942) (`run_convert_block_to_metadata_popup`) | Ignores `_cb`, hardcodes `BlockGripperPress(pid, target_idx, 120.0, 140.0)`, then clicks `"Metadata"` at the bottom of the 460 px `BlockMenu` | Will fail on any vertical split (`cb.height < 420 px`) once P0-1 restores its dispatch arm |
| [search_stateful_pbt.rs:278-281](/home/alexis/Development/folio/crates/folio-ui/tests/search_stateful_pbt.rs:278) (`click_focused_editor_and_type`) | Hardcodes `bounds.x + 80.0` and `bounds.y + 60.0` with no bounds clamp | Clicks outside narrow or short panes |

Verbatim excerpt from [layer2.rs:1624-1629](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1624) and [layer2.rs:1722-1728](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1722):

```rust
    let lx = (cb.width * 0.15).clamp(6.0, 32.0);
    let lw = (cb.width - lx - 6.0).clamp(20.0, 120.0);
    let max_ly = (cb.height - 26.0).max(8.0);
    let ly = (cb.height * 0.45).clamp(8.0, max_ly.min(260.0));
    let link_local_rect = (lx, ly, lw, 22.0);
    let click_pt = Point::new(cb.x + lx + lw * 0.5, cb.y + ly + 10.0);
...
            let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
                pane_id: pid.0,
                window_x: cb.x + 120.0,
                window_y: cb.y + 120.0,
                has_selection: false,
                click_pos: DocPos::new(block_idx, offset),
            }));
```

where

- `cb` = the focused leaf canvas rectangle (`workspace-pane-canvas-{pid}`) in window pixels.
- `lx`, `ly`, `lw` = the canvas-local X origin, Y origin, and width in logical pixels synthesized for a fake `VisibleLinkRect`.
- `max_ly` = upper bound for `ly`, floored at `8.0`, which causes `ly + 22.0` to exceed `cb.height` when `cb.height < 30.0`.
- `click_pt` = window-space point clicked by `iced_test::Simulator`.
- `window_x`, `window_y` = hardcoded window coordinates (`cb.x + 120.0`, `cb.y + 120.0`) passed to `ContextMenuRequested`, which fall outside `cb` whenever `cb.width < 120.0` or `cb.height < 120.0`.

### Concrete fix blueprint for fol-3qak

Fix both layers in this order so the real UI bug does not hide behind test skips:

1. Production fix (promote floating popovers to window-level `UnclampedPin::clamped`):
   - Move `block_menu_slot`, `insert_picker_slot`, `autocomplete_slot`, `block_export_slot`, `citation_slot`, and `comment_editor_slot` out of `clipped_layers` ([workspace_view.rs:205](/home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs:205)) into fixed positional slots in the window-level stack at [titlebar.rs:32-114](/home/alexis/Development/folio/crates/folio-ui/src/app/titlebar.rs:32), translating their canvas-local anchor `(x, y)` to window coordinates via `(tab.canvas_origin_x + x, tab.canvas_origin_y + y)` (the same pattern `active_selection_for_toolbar` already uses at [selection_toolbar.rs:83-89](/home/alexis/Development/folio/crates/folio-ui/src/app/selection_toolbar.rs:83)).
   - Keep `media_stack`, `metadata_layer`, `margin_comments_layer` (resting decks), `hover_stack`, `focus_filter_slot`, and `drop_zone_slot` inside `clipped_layers` so scrolled document elements still clip cleanly to their pane.
   - Add a minimum-height guard in `WorkspaceLayout::drop_tab_on` (or `view_split_drop_overlay`) only if product design wants to cap split depth. Otherwise window-level popovers work cleanly at every split depth.
2. Layer 2 harness fix (eliminate hardcoded pixel coordinates and add viewport-containment checks):
   - Add one shared helper `pane_safe_local_point(cb: Rectangle, x_frac: f32, y_frac: f32, pad_x: f32, pad_y: f32) -> (f32, f32)` in [layer2.rs](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1) that clamps every synthetic `VisibleBlockRect`, `VisibleLinkRect`, `BlockGripperPress`, `ContextMenuRequested`, and canvas click strictly inside `cb`.
   - Update `click_id_through_view` and `click_text_through_view` ([layer2.rs:390-430](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:390)) to assert that the target widget's `bounds` intersect `SIM_VIEWPORT` (and for pane-clipped widgets, intersect `cb`) and click the intersection center instead of blindly clicking `bounds.center()`.
   - Remove the band-aid `if cb.height < 360.0 { return; }` ([layer2.rs:2544](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2544)) and `if cb.height < 420.0 { return; }` ([layer2.rs:2780](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2780)) skips once popovers render at window level.
   - Add a deterministic regression test in [layer2.rs](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1) that creates 3 consecutive `SimDropZone::Bottom` splits (`cb.height < 100 px`) and exercises `FlagBlockAndEditMarginComment`, `HoverAndActivateUnfocusedLink`, `OpenScriptBlockPicker`, and `ConvertBlockToMetadataPopup` on the shortest leaf pane.

## Ranked verification gaps

Findings are ranked by defect-escape risk: P0 items silently drop verification or accept corrupted state, P1 items leave whole durable features or key invariants unverified, and P2 items weaken shrinking, distribution, or test speed.

### P0-1: Three Layer 2 interactions are dead no-ops in the randomized proptest

Location: [layer2.rs:2094-2108](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2094) vs [layer2.rs:3100-3102](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:3100) and [layer2.rs:1477](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1477).

Verbatim code from [layer2.rs:2094-2108](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2094):

```rust
                ViewInteraction::VerifyEntitiesInspectorTab
                | ViewInteraction::ClickUnfocusedEntityTag
                | ViewInteraction::VerifySearchBlockScopeDropdown
                | ViewInteraction::DriveSpeakerFocusPass
                | ViewInteraction::ToggleSessionTimerPopover
                | ViewInteraction::OpenScriptBlockPicker { .. }
                | ViewInteraction::TriggerScriptAutocomplete { .. }
                | ViewInteraction::OpenUnicodePickerAndPick { .. }
                | ViewInteraction::AutosaveAndUnsavedDialog { .. }
                | ViewInteraction::ExerciseIntegrationsSettings(_)
                | ViewInteraction::ExercisePublishModal { .. } => {
                    run_screenwriting_view_interaction(&mut app, &sub_driver, step, interaction);
                }
                _ => run_sidebar_and_editor_interaction(&mut app, step, interaction),
```

where

- `interaction` = one `ViewInteraction` step sampled by `arb_view_interaction()` ([layer2.rs:142-241](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:142)).
- `run_screenwriting_view_interaction` = handler function that actually implements `VerifyAdaptiveMetadataCard`, `InsertBlockViaEdgeBar`, and `ConvertBlockToMetadataPopup`.
- `run_sidebar_and_editor_interaction` = fallback handler whose wildcard arm `_ => {}` at [layer2.rs:1477](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1477) silently discards unmatched variants.

Because `replay_layer2_interactions` ([layer2.rs:3081-3111](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:3081)) duplicates this match WITH the three missing arms, deterministic unit tests pass while the randomized Layer 2 proptest drops 6/52 (11.5%) of all generated steps.

Concrete RED spec:
1. Extract a single exhaustive `dispatch_view_interaction` function with NO wildcard `_ =>` arm in either the dispatcher or sub-handlers, so adding a `ViewInteraction` variant without wiring it fails to compile.
2. Add a targeted semantic mutant check that breaks `ConfirmConvertToMetadata` or `BLOCK_INSERT_TOP_BUTTON_ID` and confirms the randomized Layer 2 proptest kills it.

### P0-2: Tautological model synchronization in spell autocorrect hides text corruption

Location: [executor_interactive.rs:1078-1114](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_interactive.rs:1078).

Verbatim code from [executor_interactive.rs:1078-1096](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_interactive.rs:1078):

```rust
fn sync_model_after_autocorrect(
    app: &FolioApp,
    model: &mut ReferenceUiModel,
    planned_edits: &[(usize, std::ops::Range<usize>, String)],
) {
    let doc_id = model.active_doc_id();
    let user_len = model.active_doc().blocks.len();
    let actual_snap = app.inspect_ui_state().active_doc_blocks;
    let before = model.active_doc().blocks.clone();
    let mut changed = false;
    for i in 0..user_len {
        if let Some((_, actual_text)) = actual_snap.get(i)
            && *actual_text != model.active_doc().blocks[i].text
        {
            model.active_doc_mut().blocks[i].text = actual_text.clone();
            changed = true;
        }
    }
```

where

- `planned_edits` = `(block_index, byte_range, replacement)` tuples predicted before running `AutoCorrectFocusedIssue` or `AutoCorrectAllIssues`.
- `actual_snap` = the live `DocumentBuffer` text read back out of `app.inspect_ui_state()` after the mutation.
- `model.active_doc_mut().blocks[i].text` = the reference model's expected block text, overwritten verbatim with `actual_text`.

If `AutoCorrectFocusedIssue` or `AutoCorrectAllIssues` deletes the wrong byte range, corrupts UTF-8 boundaries, mutates a non-target block, or silently drops fixes, `sync_model_after_autocorrect` copies the broken text straight into `ReferenceUiModel` so `assert_app_matches_model` passes.
A weaker form of the same defect exists in `execute_edit_metadata_field` ([executor.rs:1309, 1346](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor.rs:1309)), `execute_replace_focused` ([executor.rs:1623](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor.rs:1623)), `execute_yank` ([executor_interactive.rs:400, 427, 510](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_interactive.rs:400)), and `execute_accept_word_ghost` ([executor_interactive.rs:1187-1200](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_interactive.rs:1187)), all of which read production state from `app` to construct the next `ReferenceUiModel` state.

Concrete RED spec:
1. Replace `sync_model_after_autocorrect` with pure forward application of `planned_edits` (applied in reverse byte-offset order per block) directly onto `model.active_doc_mut().blocks`, asserting that `actual_snap` equals the model's independently computed strings.
2. Model `kill_ring: VecDeque<String>` inside `ModelTab` (bounded to the documented ring capacity) and derive `next` metadata edits strictly from `model.active_doc().metadata_snapshot()`.
3. Calibrate with a semantic mutant that shifts `raw_range.end` by `-1` inside `AutoCorrectFocusedIssue` and confirm Layer 1 kills it immediately.

### P0-3: `block_id_oracle` checks forward persistence only, not bijection or uniqueness

Location: [oracles.rs:319-339](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:319).

Verbatim code from [oracles.rs:319-339](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:319):

```rust
        if let Some(doc_id) = snap.active_doc_id {
            let id_map = ctx.block_id_oracle.entry(doc_id).or_default();
            for (blk, &actual_id) in active_model
                .blocks
                .iter()
                .zip(snap.active_doc_block_ids.iter())
            {
                if blk.uid == 0 {
                    continue;
                }
                if let Some(&expected_id) = id_map.get(&blk.uid) {
                    assert_eq!(
                        actual_id, expected_id,
                        "step {step_idx} ({action:?}): durable BlockId changed for model uid {} (expected {expected_id}, got {actual_id})",
                        blk.uid
                    );
                } else {
                    id_map.insert(blk.uid, actual_id);
                }
            }
        }
```

where

- `id_map` = per-document `HashMap<u64, u64>` mapping `ModelBlock::uid` to the first observed `Block::id`.
- `blk.uid` = the model's monotonically assigned logical block identifier (`0` marks synthetic bibliography entries).
- `actual_id` = the live `Block::id` from `DocumentBuffer` at that index.

Two failure classes escape this check:
1. Non-injectivity (ID aliasing): if `BlockMenuDuplicate` or a split/merge accidentally copies an existing `Block::id` onto a newly inserted block with a fresh `blk.uid`, `id_map.insert(new_uid, duplicate_id)` succeeds without error.
2. Stale ID reuse and non-zero/uniqueness: `block_id_oracle` never checks that `snap.active_doc_block_ids` contains only unique non-zero IDs, never checks that a newly allocated `blk.uid` does not collide with any previously seen `actual_id` in that document, and skips completely when `ctx.settled == false` ([oracles.rs:302](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:302)).

Concrete RED spec:
1. Store both `uid_to_id: HashMap<u64, u64>` and `id_to_uid: HashMap<u64, u64>` per document in `StepCheckCtx`.
2. On every settled step (and on every unsettled step without pending bibliography writebacks), assert all live `snap.active_doc_block_ids` are non-zero and pairwise distinct, and assert `id_to_uid.insert(actual_id, blk.uid)` never maps an existing `actual_id` to a different `blk.uid`.
3. Calibrate with a semantic mutant in `DocumentBuffer::duplicate_blocks` that reuses the source block's `id` and verify Layer 1 kills it.

### P0-4: `assert_render_cache_matches` checks only counts and skips 16 mutating actions

Location: [oracles.rs:1965-2001](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1965) and [oracles.rs:155-184](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:155).

Verbatim code from [oracles.rs:1971-1999](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1971):

```rust
        let (cached, uncached) = app
            .render_pane_cached_vs_uncached(pane.pane_id, pane_w, pane_h)
            .expect("visible pane renders cached vs uncached pair");
        assert_eq!(
            cached.glyph_count, uncached.glyph_count,
...
        );
        assert_eq!(
            cached.rect_count, uncached.rect_count,
...
        );
        assert_eq!(
            cached.visible_blocks, uncached.visible_blocks,
...
        );
        assert_eq!(
            cached.block_rects.len(),
            uncached.block_rects.len(),
...
        );
        assert_eq!(
            cached.link_rects, uncached.link_rects,
...
        );
```

where

- `cached` = `PreparedDocumentFrame` produced using the live shared `UiBlockCache` and `GlyphAtlas` ([test_helpers.rs:1215-1226](/home/alexis/Development/folio/crates/folio-ui/src/app/test_helpers.rs:1215)).
- `uncached` = `PreparedDocumentFrame` produced on an identical cloned `DocumentBuffer` with a brand-new `UiBlockCache` and `GlyphAtlas` ([test_helpers.rs:1227-1240](/home/alexis/Development/folio/crates/folio-ui/src/app/test_helpers.rs:1227)).
- `glyph_count`, `rect_count`, `block_rects.len()` = summary counts only.

Three defects weaken this differential oracle:
1. Count-only comparison: if a cache-key omission returns a cached frame with stale theme colors, wrong selection or search highlight colors, stale spell-squiggly geometry, or wrong glyph atlas UVs with the same quad count, `cached.glyph_count == uncached.glyph_count` and `cached.rect_count == uncached.rect_count` still pass.
2. Warm-up pass hides frame-1 staleness: `render_pane_cached_vs_uncached` runs Pass 1 on `doc` ([test_helpers.rs:1197](/home/alexis/Development/folio/crates/folio-ui/src/app/test_helpers.rs:1197)) before comparing Pass 2 vs Pass 3. If Pass 1 itself heals a stale cache entry only after a height update, comparing Pass 2 vs Pass 3 misses a genuine frame-1 rendering glitch.
3. Whitelist misses 16 mutating actions: `should_verify_render_cache` ([oracles.rs:155-184](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:155)) omits `ToggleBlockFlag`, `AppendBlockComment`, `EditBlockCommentTurn`, `RemoveBlockComment`, `InsertDocumentMetadata`, `EditDocumentMetadataField`, `RawEditLifecycle`, `TypeMarkdownPrefixShortcut`, `TriggerEnterBlockShortcut`, `ExitBlockNewline`, `TriggerCitationAutocomplete`, `EditorKillOp`, `ContextMenuOp`, `DeleteSelectedBlocks`, `OpenUnicodePickerAndInsert`, and `ToggleDocumentMapSection`.

Concrete RED spec:
1. Expose a deterministic render-list digest (or exact `Vec<RectInstance>` and quantized `(pos_x, pos_y, width, height, color)` glyph positions) on `PreparedDocumentFrame` and assert exact equality between `cached` and `uncached` (comparing `block_rects` values, not just `.len()`).
2. Remove the whitelist in `should_verify_render_cache` and verify on every settled step that changes document version, theme, typography, flags, focus filter, search highlights, or active pane (at least every Nth step or whenever dirty).
3. Calibrate with a semantic mutant that removes `theme` or `focus_dimming` from the `UiBlockCache` key and verify Layer 1 kills it.

### P0-5: Common-mode production helpers in entity rename, speaker focus, citations, and Layer 2 HUD

Multiple oracles and executors call the production algorithm they are supposed to verify:

| File and line | Production helper called by test | Bug class that escapes |
|---|---|---|
| [executor_screenplay.rs:398, 407, 421, 1035, 1050, 1123](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_screenplay.rs:398) | `find_entity_prose_mentions`, `plan_entity_rename`, `upsert_entity_in_metadata` | Wrong word-boundary matching, missed alias rewrites, or dropped metadata entity fields |
| [executor_screenplay.rs:678, 689](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_screenplay.rs:678) | `folio_ui::render_list::block_matches_focus_filter` | Speaker focus filter matching wrong dialogue or missing parentheticals |
| [layer2.rs:718-749](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:718) | Reads `app.documents[..].screenplay_page_breaks`, `clamped_frame_typography`, `screenplay_page_body_height_px`, `non_omitted_height_between` | Wrong screenplay page count in the status HUD |
| [oracles.rs:774-783](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:774) | `app.recompute_active_headings()` and skips `len > VIRTUAL_WINDOW_BLOCK_THRESHOLD` | Wrong heading extraction or broken Outline scaling cap on `large_1600.md` |
| [oracles.rs:1265-1270](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1265) and [test_oracles.rs:139-179](/home/alexis/Development/folio/crates/folio-ui/src/app/test_oracles.rs:139) | `app.recompute_active_spell_issues()` using `spell_worker`'s live `personal()`, `session_ignore()`, `cited_authors()` | Bug in `SpellWorker` syncing `personal`/`session_ignore`/`cited_authors` passes because oracle reads worker's own copies |
| [oracles.rs:1613-1666](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1613) | Checks only `actual_lib_keys == expected_lib_keys` and `cached.formatted.entries.len() == fresh_formatted.entries.len()`, and feeds `index_snap` instead of `model.citation_library` | `SaveCitationEditor` failing to update `title` or `authors` in `CitationSearchIndex`, or formatted bibliography entry text corruption |
| [oracles.rs:1464-1484](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1464) | Asserts `*cached_ver <= doc_snap.version` on `open.screenplay_page_breaks` | Stale pagination cache (`cached_ver == 0` forever) still satisfies `<= doc_snap.version` |
| [model.rs:3159](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/model.rs:3159) | `folio_ui::block_picker::record_block_type_usage` (with zero oracle assertion in `oracles.rs`) | Broken frecency decay or persistence in `block_type_usage` |

Concrete RED spec:
1. In [oracles.rs:774-783](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:774), derive expected Outline headings directly from `expected_full_blocks` (filtering `Heading1..Heading6` when `len <= VIRTUAL_WINDOW_BLOCK_THRESHOLD`), AND assert `snap.active_doc_headings.is_empty()` when `len > VIRTUAL_WINDOW_BLOCK_THRESHOLD` so the scaling cap itself is verified.
2. In [oracles.rs:1613-1666](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1613), compare `(cite_key, title, authors, entry_type)` for every entry in `CitationSearchIndex` against `model.citation_library`, and compare full `cached.formatted.entries` vectors (not just `.len()`).
3. In [oracles.rs:1481](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1481), assert `*cached_ver == doc_snap.version` when `ctx.settled` is true.
4. In `recompute_active_spell_issues`, pass `model.personal_words`, `model.session_ignored_words`, and `expected_authors` from `ReferenceUiModel` instead of reading them back from `self.services.spell_worker`.
5. Write an independent 20-line naive regex/token helper in `executor_screenplay.rs` for expected entity rename and speaker-focus membership (speaker owns consecutive `Parenthetical`/`Dialogue` blocks until the next non-dialogue block).

### P1-1: Missing Layer 1 and Layer 2 coverage for `AppUpdate`, `SessionTimer`, `Video`, and `Motion`/`FocusVeil`

All four subsystems have real state machines, persistent settings, or live Iced subscriptions in [app/mod.rs:1438-1467](/home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs:1438) that `oracles.rs` ignores completely.

Look at [oracles.rs:426-434](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:426):

```rust
    let expected_fx_timer = model.is_firefox_sync_timer_active();
    let expected_live_subs = 3 + usize::from(expected_armed) + usize::from(expected_fx_timer);
    assert_eq!(
        ctx.sub_driver.borrow().active_subscription_count(),
        expected_live_subs,
        "step {step_idx} ({action:?}): live Iced subscription count diverged (expected 3 base + {} autosave + {} firefox sync)",
        usize::from(expected_armed),
        usize::from(expected_fx_timer)
    );
```

where

- `expected_armed` = whether the one-shot autosave deadline subscription is armed.
- `expected_fx_timer` = whether the 10-minute Firefox Sync timer subscription is active.
- `expected_live_subs` = hardcoded expected subscription count, which never accounts for `SessionTimerTick` ([app/mod.rs:1438](/home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs:1438)), `MotionFrame` / `FocusVeilTimeout` / `FocusVeilWake` ([motion_ops.rs:200-220](/home/alexis/Development/folio/crates/folio-ui/src/app/motion_ops.rs:200)), `VideoPlayerAction::Tick` ([app/mod.rs:1444](/home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs:1444)), or `UpdateAction::AutoCheckTick` ([app/mod.rs:1460](/home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs:1460)).

And look at [oracles.rs:701-710](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:701): `open_modals` omits `app.is_update_popover_open()` and `app.is_substack_wizard_open()`, and `execute_press_escape` ([executor.rs:2307-2373](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor.rs:2307)) omits both overlays too.

Concrete RED specs:
1. `AppUpdate`:
   - Add `skipped_update_version: Option<String>` and modeled `UpdatePhase` transitions (`CheckStarted`, `CheckResult(UpToDate | Available | Error)`, `SkipVersion`, `StartInstall`, `DownloadProgress`, `DownloadFinished`, `CancelInstall`, stale `check_seq`/`install_seq` injection) to `ReferenceUiModel` and `UiAction`.
   - Include `is_update_popover_open()` and `is_substack_wizard_open()` in `open_modals` ([oracles.rs:701](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:701)) and `expected_live_subs` ([oracles.rs:427](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:427)).
   - Add `ViewInteraction::ExerciseUpdatePopover` to `arb_view_interaction()` clicking `STATUS_UPDATE_TRIGGER_ID`, `UPDATE_POPOVER_SKIP_ID`, `UPDATE_POPOVER_LATER_ID`, and `SETTINGS_AUTO_UPDATE_CHECKBOX_ID`.
2. `SessionTimer`:
   - Add `UiAction::SessionTimerOp(StartPause | Preset(25 | 45) | Custom(u32) | SetTarget(Words | Pages, u32) | ClearTarget | Reset | Tick(u32))` and model `elapsed_secs`, `is_ticking`, and `net_words_added` across edits and tab switches, asserting `expected_live_subs` increments by 1 strictly while ticking and drops back to 0 idle timers on Pause/Finish/Reset.
   - Upgrade Layer 2 `ToggleSessionTimerPopover` ([layer2.rs:2499-2534](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2499)) to click `SESSION_TIMER_START_PAUSE_ID`, `SESSION_TIMER_PRESET_25_ID`, `SESSION_TIMER_TARGET_WORDS_ID`, and `SESSION_TIMER_RESET_ID` instead of opening and immediately pressing Escape.
3. `Video` blocks:
   - Add `BlockType::Video` to `RawEditLifecycle` (alongside `Image` and `Table`) plus a `VideoFixtureOp` (`InsertVideo`, `EditRawPath`, `TogglePlay`, `Seek`, `ToggleMute`, `DeleteVideo`, `Undo`/`Redo`), asserting `BlockId` continuity, markdown serialization round-trip, and `has_playing_video()` subscription gating.
4. `MotionClock` and Focus Veil:
   - Add a Layer 1 swarm profile (or per-trace boolean `motion_instant_mode: bool`) that boots with `app.set_motion_instant_mode(false)`, steps `app.step_motion_ms(16.0)` across panel toggles, tab switches, `ReduceMotion(true)` mid-flight snapping, and `FocusVeilTimeout` / `FocusVeilWake`, and verifies `expected_live_subs` equals 0 active animation subscriptions once converged.

### P1-2: Uncovered editing, formatting, publishing failure, and async-cancel paths

1. Cross-block selection operations: `KillRegion`, `CopyRegion`, `ContextCut`, `ContextCopy`, and `PaletteCommandId::Cut` all return early unless `live_single_block_selection` is `Some(...)` ([executor.rs:1369](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor.rs:1369), [executor_interactive.rs:343, 377, 638, 669](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_interactive.rs:343), [executor_palette.rs:226](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor_palette.rs:226)), even though `PositionCursorAndSelect` generates `CrossBlockForward` selections.
2. `SelectionFormat` toolbar: Bold, Italic, Underline, Strikethrough, and Unlink (`SelectionFormatAction::Toggle`, `RemoveLink`) have zero Layer 1 actions and zero Layer 2 clicks ([selection_toolbar.rs:26-33](/home/alexis/Development/folio/crates/folio-ui/src/app/selection_toolbar.rs:26)).
3. `BlockExport` menu: `BlockExportAction` (Table CSV/XLSX and 6 Bibliography formats in [block_export.rs:122-140](/home/alexis/Development/folio/crates/folio-ui/src/app/block_export.rs:122)) has zero Layer 1 or Layer 2 coverage.
4. `PublishWorkflow` error and partial-failure paths: [executor.rs:2882-2958](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/executor.rs:2882) injects `Ok(...)` exclusively, never `Err(...)` or mixed-outcome `PublishFinished` (one platform succeeds, one fails), never edits `title`/`description`, never sets `post_url: Some(...)`, and never calls `RemoveSubstackPublication`.
5. Async batch cancellation: `CancelReplaceAll` and `CancelSpellFixAll` are never generated because `executor.rs:1670` and `executor_interactive.rs:1036` call `settle_workers` immediately after starting the job.
6. `SmartQuotes` and continuous typography: `TEXT_SNIPPETS` ([fixtures.rs:192-199](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/fixtures.rs:192)) contains zero ASCII quotes (`"`, `'`) or dashes (`--`, `---`), so `TypoMutation::SmartQuotes` never triggers an actual smart-quote rewrite. `StepLineHeight` and `StepMeasure` are never emitted.
7. Autosave and crash durability content blind spots: `assert_autosave_file_contents_match_model` ([oracles.rs:466-471](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:466)) runs only on `AdvanceClockMs` and `MutateSetting(Autosave)` (not after `Relaunch` or `ExternalDiskModify`) and compares only `(BlockType, String)`, ignoring `BlockAnnotations` (flags and comment chains), dual-dialogue bits, and `DocumentMetadata` payloads. `verify_crash_durability_oracle` ([oracles.rs:638-651](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:638)) has the same omission.

Concrete RED specs:
1. Add `SelectionFormatOp(Bold | Italic | Underline | Strikethrough | ApplyLink | RemoveLink)` to `UiAction` and Layer 2 (`EditSelectionLinkWithShiftAndColon` expanded to cycle inline format pills and assert Markdown markers and active pill state).
2. Add `PublishOutcomeKind::{AllOk, PartialFailure, AllErr}` to `UiAction::PublishWorkflow`, asserting sidecar records only succeeded targets and preserves prior links on failure.
3. Add `UiAction::StartAndCancelReplaceAll` / `StartAndCancelSpellFixAll` that interleave an edit, tab switch, or cancel before settling, asserting clean cancellation and zero stale partial batches.
4. Extend `assert_autosave_file_contents_match_model` and `verify_crash_durability_oracle` to assert exact equality of parsed `BlockAnnotations`, `DocumentMetadata`, and dual-dialogue flags on every autosave write and relaunch.
5. Add straight-quote and em-dash snippets (`"quoted"`, `don't`, `a--b`) to `TEXT_SNIPPETS` and model smart-quote conversion when `settings.writing.smart_quotes` is enabled.

### P1-3: Layer 2 weak assertions, selector collisions, direct `app.update` bypasses, and harness fragmentation

1. Dirty-state autosave HUD blind spot: `assert_iced_autosave_hud` ([layer2.rs:706](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:706)) has `TabSaveState::Dirty => {}` with no assertion that `STATUS_AUTOSAVE_INDICATOR_ID` is absent. A bug that leaves `"Autosaved"` stuck on screen after a fresh edit would pass Layer 2.
2. Incomplete `dismiss_overlays_via_ui`: [layer2.rs:467-483](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:467) omits `is_update_popover_open()`, `is_substack_wizard_open()`, `is_unsaved_changes_dialog_open()`, `is_citation_editor_open()`, `is_kill_ring_picker_open()`, `is_context_menu_open()`, `is_confirm_convert_to_metadata_open()`, and `active_unicode_picker_snapshot().is_some()`.
3. Fragile text and arithmetic selectors:
   - `run_tab_drag_interaction` ([layer2.rs:1227-1229](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1227)) locates tabs via `sim.find(target_tab_title.as_str())`. When two panes open the same file or a heading matches the file name, `sim.find` clicks the first match in tree order instead of `source_pane`'s last tab.
   - `assert_iced_view_reflects_app_state` ([layer2.rs:786-795](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:786)) checks headings via raw `sim.find(heading_title.as_str())`, which can false-pass by matching identical text in a tab title or search input.
   - `run_citation_reset_via_ui` ([layer2.rs:1311-1314](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:1311)) computes dropdown option clicks by raw vertical arithmetic `bounds.y + bounds.height + bounds.height * (alt_row_idx as f32 + 0.5)` instead of `DropdownOptionSelector`.
   - `run_insert_block_via_edge_bar` ([layer2.rs:2901](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2901)) and `run_convert_block_to_metadata_popup` ([layer2.rs:2969](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2969)) click raw text `"Quote"` and `"Metadata"`.
4. Direct `app.update` bypasses inside Layer 2: `run_click_unfocused_entity_tag` ([layer2.rs:2323-2345](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:2323)) renders a fake `1000 x 800` frame and dispatches `Message::Document(DocumentSignal::LeftPressed { ... })` directly without `iced_test::Simulator`, skipping real view hit-testing and overlay occlusion checks.
5. Fragmented Search Layer 2 harness: [search_stateful_pbt.rs](/home/alexis/Development/folio/crates/folio-ui/tests/search_stateful_pbt.rs:1) runs a separate 20-case Layer 2 proptest that duplicates `build_sim` / `replace_input_via_ui` helpers, never calls `assert_iced_view_reflects_app_state`, and never combines Search with split panes, overlays, or autosave.

Concrete RED specs:
1. Change `TabSaveState::Dirty => {}` at [layer2.rs:706](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/layer2.rs:706) to assert `sim.find(iced_test::selector::id(STATUS_AUTOSAVE_INDICATOR_ID)).is_err()`.
2. Give every rendered tab pill a stable semantic ID (`tab-pill-{pane_id}-{tab_idx}`) and update `run_tab_drag_interaction` to locate the exact source tab by ID.
3. Replace raw pixel math in `run_citation_reset_via_ui` with `DropdownOptionSelector`, and route `run_click_unfocused_entity_tag` through real `Simulator` `point_at` + `click` on `workspace-pane-canvas-{pid}`.
4. Add a `ViewInteraction::SearchPanelOp` to the main Layer 2 proptest in `layer2.rs` (or call `assert_iced_view_reflects_app_state` inside `search_stateful_pbt.rs`).

### P2-1: Weak `DocumentMap` collapsed-set oracle and wall-clock flake risk in `doc_map.rs`

1. In [oracles.rs:1914-1927](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/oracles.rs:1914), `assert_doc_map_oracle_matches` verifies only `live_collapsed_count == expected_collapsed_count` (cardinality only, not which heading `BlockId`s are collapsed) and skips non-active documents.
2. In [doc_map.rs:526](/home/alexis/Development/folio/crates/folio-ui/tests/doc_map.rs:526), a 50,000-block test asserts wall-clock latency `elapsed_ms < 250`. Under debug builds, parallel `cargo test`, or busy CI/Nix sandboxes, wall-clock budgets flake unpredictably.
3. `doc_map.rs` also asserts exact pixel bounding boxes and pixel counts ([doc_map.rs:2555-2691, 2860-2987](/home/alexis/Development/folio/crates/folio-ui/tests/doc_map.rs:2555)), which creates brittle layout locks when font metrics or spacing adjust.

Concrete RED spec:
1. Map `model.active_doc().collapsed_heading_uids` through `block_id_oracle` and assert exact `BTreeSet<u64>` equality with `app.active_collapsed_headings_copy()` in `oracles.rs`.
2. Replace the `elapsed_ms < 250` wall-clock assertion in `doc_map.rs` with an algorithmic work assertion (count of blocks visited `<= visible_window + constant` or move the timing check to a dedicated benchmark binary).

### P2-2: Generator waste, fragile modulo shrinking, unreachable error/empty states, and real-time sleeps

1. High silent no-op rate in `UiAction` generators:
   - `PublishWorkflow` carries weight 6 in `arb_chrome_action` ([actions.rs:1244](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/actions.rs:1244)) and weight 5 in `arb_durability_and_relaunch_action` ([actions.rs:1487](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/actions.rs:1487)), yet no-ops until `SetAtprotoSession` or `SetSubstackPublications` connects a target.
   - `EditBlockCommentTurn` and `RemoveBlockComment` (weight 4 in `arb_core_edit_action`), `EditDocumentMetadataField` and `RefreshDocumentMetadataInferred` (weight 3), `TypeMarkdownPrefixShortcut` (no-ops on non-`Text` blocks), `KillRegion`/`CopyRegion`/`ContextCut`/`ContextCopy` (require an immediately preceding single-block selection), and `SetFileSubmenu`/`SelectSettingsTab` (require the menu or modal to already be open) silently return without mutating state whenever preconditions are unmet.
2. Fragile modulo shrinking: almost every `UiAction` indexes blocks, tabs, or panes with `slot % len`. When `proptest` shrinks a trace by deleting an earlier `InsertBlock` or `NewTab`, every later `slot % len` shifts to a different target, causing `max_shrink_iters` (300 in L1, 100 in L2) to exhaust before reaching a minimal counterexample.
3. Unreachable document and I/O boundary states:
   - Every PBT fixture starts with 2 to 4 non-empty blocks ([fixtures.rs:25-95](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/fixtures.rs:25)). Layer 1 never boots on a 0-byte empty `.md` file, a file with corrupt UTF-8 or unreadable permissions, or a corrupt or unknown-version sidecar JSON file on disk.
   - `TreeWriteback` rebase/conflict paths (editing concurrently while `HeightConvergenceWorker` or `CitationWorker` has an in-flight batch) are lightly exercised because `action_requires_settle` settles almost every action and `DocMapAndConcurrencyHeavy` runs only 12 cases of 12 to 28 steps ([main.rs:514-530](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/main.rs:514)).
4. Wall-clock sleeps and long timeouts across test files:
   - [test_helpers.rs:367, 384](/home/alexis/Development/folio/crates/folio-ui/src/app/test_helpers.rs:367) and [sub_driver.rs:245-274](/home/alexis/Development/folio/crates/folio-ui/tests/ui_stateful_pbt/sub_driver.rs:245): `flush_background_workers_sync` / `settle_workers` spin 64 times then `thread::sleep(1ms)` with a 30-second timeout. During `cargo mutate`, a mutant that hangs a worker stalls each worker slot for 30 seconds before failing.
   - [worker_events.rs:960-963](/home/alexis/Development/folio/crates/folio-ui/tests/worker_events.rs:960): `while app.has_pending_background_workers() { std::thread::sleep(1ms); }` with a 5-second wall-clock loop.
   - [ui_state_regressions.rs:1269-1277](/home/alexis/Development/folio/crates/folio-ui/tests/ui_state_regressions.rs:1269): 5 ms sleep loop up to 500 ms waiting for `Arc::downgrade` release.

Concrete RED specs:
1. Add stateful compound actions for dependent preconditions (for example `SelectAndKillOrCopy`, `OpenMenuAndSelectSubmenu`, `ConnectAndPublish`, `AddThenEditOrDeleteComment`) and track no-op ratios per action variant in debug stats so degenerate weights surface immediately.
2. Add an empty `empty.md` fixture and a `CorruptSidecarOnDisk` / `ConcurrentEditBeforeWritebackDrain` action to `DocMapAndConcurrencyHeavy` (raising its case budget from 12 to 32).
3. Replace polling `thread::sleep(1ms)` in `flush_background_workers_sync` and `worker_events.rs` with a condvar/notify barrier on worker completion (or reduce timeout to 3 seconds under `FOLIO_MUTATION_TESTING=1` / `FOLIO_PBT_SHRINK_ITERS=0`) so hung mutants fail fast.

## Recommended implementation sequence

1. Land P0-1 (wire all `ViewInteraction` arms exhaustively) together with the `fol-3qak` production popover-promotion fix and Layer 2 coordinate clamping helper.
2. Fix the P0 oracle holes in one focused hardening pass: P0-2 (forward-computed spell autocorrect model), P0-3 (true `BlockId` bijection), P0-4 (exact render-frame digest and full action coverage), and P0-5 (remove common-mode production helpers from entity rename, speaker focus, Outline cap, citation fields, and Layer 2 HUD).
3. Expand Layer 1 and Layer 2 coverage for the P1 unmodeled subsystems (`AppUpdate`, `SessionTimer`, `Video`, non-instant `MotionClock` / Focus Veil, `SelectionFormat`, `BlockExport`, publish partial failure, and async cancel).
4. Clean up P2 shrinking, no-op ratios, empty/corrupt fixtures, and fast-fail worker barriers, then calibrate every new oracle with targeted semantic mutants via `cargo mutate`.
