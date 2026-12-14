# Audit 01: UI scaling, app state coherence, overlays, and architecture

Audit date: 2026-12-14.
Scope: 45 files (35,866 lines) covering all 40 files in `crates/folio-ui/src/app/`, plus `workspace.rs`, `settings.rs`, `motion.rs`, `motion_widgets.rs`, and `match_review.rs`.
Method: Read-only source inspection against `AGENTS.md` scaling rules (`O(viewport)` UI thread, single-owner derived views, 1,500-line compile-time gate) and `software-design/SKILL.md` (Ousterhout, Muratori, and User design rules).

## Terminology

- `B`: the total number of blocks in a document buffer.
- `H`: the number of heading blocks or entity hits in a document.
- `E`: the number of formatted bibliography entries in a document.
- `O`: the number of inline citation occurrences in a document.
- UI thread: the Iced event-loop thread that runs `FolioApp::update` and `FolioApp::view`. Every call on this thread blocks frame presentation and typing latency.
- Live document: a `DocId` referenced by at least one open tab in `self.workspace` and `self.tab_models`.
- Stock: a state container owned by a module, such as `self.documents` or `self.tab_models` (User, `software-design`).
- Flow: a state transition operation that updates one or more stocks together (User, `software-design`).

## Executive summary

This review found 23 concrete defects and structural risks across the 45 files in scope.

| Severity | Count | Focus |
|---|---:|---|
| P0 (Critical) | 3 | Permanent memory leak of closed manuscripts (`self.documents`), silent unsaved data loss on pane close and update restart, stuck 30 fps video playback timer |
| P1 (High) | 9 | `O(B log B)` and `O(B)` UI-thread scans in focus filters, entity rename, publishing, and bibliography export. Per-frame and per-update work in `view()` and `update()`. Blocking modals pierced by global shortcuts. Unfocused pane state corruption. |
| P2 (Medium) | 8 | Parallel close-cleanup leaks, cross-tab motion animation bleed, always-miss media cache fast path, single-owner derived-view drift, eager favicon startup load, widget-tree slot shift, 1,500-line build-gate proximity, god-object state leakage |
| P3 (Low) | 3 | Dead legacy `O(all words)` minimap code in `match_review.rs`, per-frame Unicode ranking and unfiltered block-picker nav, avoidable hot-path allocations |
| Total | 23 | |

The root cause of most P0 and P1 state defects is one architectural gap: `FolioApp` exposes mutable stocks (`workspace`, `tab_models`, `documents`, `media`, `overlay`, `motion`) across 30+ `impl FolioApp` files instead of routing every lifecycle change through one owner method. Callers close panes, switch focus, open overlays, or edit documents while skipping sibling stock updates.

```mermaid
flowchart TD
    CloseTab["CloseTab -> finish_close_tab"] --> TabModels["tab_models (pruned)"]
    ClosePane["ClosePane / KeepOnlyPane -> prune_orphaned_tab_models"] --> TabModels
    CloseTab -. "never removes closed DocId" .-> Documents["documents (unbounded leak)"]
    ClosePane -. "bypasses UnsavedChangesConfirm" .-> Documents
    Documents --> UpdateLoop["FolioApp::update -> sync_metadata_abstract_editors (locks all docs)"]
    Documents --> Relaunch["restart_updated_appimage (reopens closed files)"]
    PaneEdit["metadata / comments / drag handlers"] -. "raw focused_pane write" .-> Workspace["workspace.focused_pane"]
    Workspace -. "skips on_active_document_changed" .-> Hub["DocumentIndexHub + workers"]
    VideoEdit["Block edit above playing video"] -. "orphans (PaneId, old_idx)" .-> VideoMap["media.video_players (30 fps timer stuck)"]
```

## Findings summary table

| ID | Severity | File:Line | Bug or debt summary | Concrete fix |
|---|---|---|---|---|
| F01 | P0 | [autosave_ops.rs:1129-1148](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1129-L1148), [document_ops.rs:146-179](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L146-L179), [test_helpers.rs:946-1009](file:///home/alexis/Development/folio/crates/folio-ui/src/app/test_helpers.rs#L946-L1009) | `self.documents` is never pruned when tabs or panes close, leaking entire manuscripts in RAM, resurrecting closed files on AppImage restart, and locking closed docs on every `update()`. | Remove unreferenced `DocId` from `self.documents` in one shared `reconcile_closed_tabs_and_docs()` method and assert `documents.len() == live_open_doc_ids().len()` in `check_internal_invariants()`. |
| F02 | P0 | [document_ops.rs:537-547](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L537-L547), [update_ops.rs:425-446](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_ops.rs#L425-L446) | `ClosePane` (`C-x 0`) and `KeepOnlyPane` (`C-x 1`) bypass `UnsavedChangesConfirm` and drop unsaved edits. `restart_updated_appimage` exits before flushing dirty docs whose 1 s autosave timer has not fired. | Route `ClosePane` and `KeepOnlyPane` through the `UnsavedChangesConfirm` gate. Force-flush all dirty open docs (or gate with `UnsavedChangesConfirm` when autosave is off) before AppImage relaunch. |
| F03 | P0 | [app_state.rs:149](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs#L149), [video_ops.rs:100-110](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L100-L110), [video_ops.rs:186-198](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L186-L198) | `media.video_players` keys sessions by `(PaneId, block_idx)` instead of `(TabId, BlockId)`, causing an unstoppable 30 fps idle CPU spin after edits above a playing video and wrong-tab frame bleed. | Key `video_players` by `(TabId, BlockId)` (plus verify `session.path() == loaded.path`), pause or prune sessions on tab/pane close, and prune sessions whose `BlockId` disappears. |
| F04 | P1 | [focus_filter.rs:64-168](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L64-L168), [focus_filter.rs:350-375](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L350-L375), [focus_filter.rs:494-542](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L494-L542) | `step_active_focus_filter` runs `O(B log B)` full-document scans on the UI thread. `focus_filter_bar_counts` scans up to 8,192 blocks via `block(i)` or sorts all entity hits on every `view()` frame. | Step entity turns from `entity_cache` (or SumTree flag summaries), cache pre-sorted turn indices per `(doc_id, version, filter)` on edit or worker completion, and never scan in `view()`. |
| F05 | P1 | [entities_inspector.rs:469](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L469), [entities_inspector.rs:525](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L525), [entities_inspector.rs:820-882](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L820-L882) | Opening or saving Edit Entity runs `compute_entity_index_uncached` over all `B` blocks on the UI thread. `view_entity_occurrences` sorts all hits and locks `open.doc` up to 80 times per `view()` frame. | Read prose hits from `entity_cache` (or compute rename plans off-thread via `BlockEvalPool`), and cache the top 80 occurrence preview strings per `(doc_id, entity, revision)`. |
| F06 | P1 | [widgets.rs:394-434](file:///home/alexis/Development/folio/crates/folio-ui/src/app/widgets.rs#L394-L434), [widgets.rs:772-791](file:///home/alexis/Development/folio/crates/folio-ui/src/app/widgets.rs#L772-L791) | Global shortcuts in `classify_key_press` fire while blocking modals are open (destroying `UnsavedChangesConfirm` and stealing focus behind modals), and `Ctrl+H` is intercepted in Emacs mode. | Gate non-Escape global shortcuts behind `!ctx.blocking_modal_open` and restrict `Ctrl+H` search-replace shortcut to `KeymapMode::Cua`. |
| F07 | P1 | [update.rs:66-78](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L66-L78), [metadata_ops.rs:399-443](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L399-L443) | `sync_metadata_abstract_editors` runs on every `update()` (including 60 to 120 fps `MotionFrame`), locking every document and cloning all 13 `DocumentMetadata` strings before checking `doc_version`. | Skip `sync_metadata_abstract_editors` on motion/hover ticks, check `(block_id, version)` inside `open.doc.read` before cloning, and restrict updates to the active or mutated `DocId`. |
| F08 | P1 | [update.rs:416-423](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L416-L423), [document_ops.rs:783-869](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L783-L869) | `WorkerEvent::SpellUpdated` ignores `doc_id` and rebuilds `DocumentMapMatches::from_spell_issues` (`O(issues)`) even when `outline_open == false`. `refresh_active_doc_map` repeats that `O(issues)` rebuild and copies `image_aspects` on every keystroke. | Guard `refresh_active_doc_map` with `self.settings.panels.outline_open`, check `doc_id == active_doc_id` on `SpellUpdated`, cache `DocumentMapMatches` by `spell_cache.revision()`, and share `Arc<HashMap>` for `image_aspects`. |
| F09 | P1 | [metadata_ops.rs:533](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L533), [margin_comments.rs:890](file:///home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs#L890), [update.rs:545](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L545), [entities_inspector.rs:269-295](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L269-L295) | Nine pane-focus or tab-switch handlers bypass `on_active_document_changed()`, including five direct `self.workspace.focused_pane = pane_id` writes with zero worker/view sync and `inspect_entity_from_canvas` reading the wrong pane's cache. | Make `focused_pane` private behind `focus_pane(pane_id)` and route every pane/tab focus switch through `focus_pane_and_sync()` calling `on_active_document_changed()`. |
| F10 | P1 | [integrations_ops.rs:1173](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs#L1173), [block_export.rs:205-214](file:///home/alexis/Development/folio/crates/folio-ui/src/app/block_export.rs#L205-L214), [autosave_ops.rs:295-363](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L295-L363), [video_ops.rs:59-75](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L59-L75) | Synchronous `O(B)` walks (`extract_common_publish_doc` twice, unconditional `iter_blocks` in bibliography export) and blocking disk/media I/O (`autosave_worker.flush_sync`, `fs::read` + SHA-256, image/video probing) block the UI thread. | Move publish extraction, file loading, and media probing to background `Task::perform` jobs. Skip the `iter_blocks` fallback when `formatted.entries` and `records` are non-empty. Cancel queued autosave jobs per `DocId` instead of flushing the whole queue. |
| F11 | P1 | [inspector_view.rs:379-429](file:///home/alexis/Development/folio/crates/folio-ui/src/app/inspector_view.rs#L379-L429), [inspector_view.rs:688](file:///home/alexis/Development/folio/crates/folio-ui/src/app/inspector_view.rs#L688) | `view_document_citations_drawer` scans `occurrences` twice per entry (`O(E * O)`) with no row cap on every `view()` frame. `view_focused_spelling_section` runs FST Levenshtein `suggest_for_word` on every `view()` frame. | Precompute per-key `(first_block, occ_count)` in `CitationDocOutput` and cap or window rendered rows. Cache suggestions in `SpellingUiState` when `focused_issue` or `dict_epoch` changes. |
| F12 | P1 | [overlay_state.rs:215-244](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L215-L244), [overlay_state.rs:718-786](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L718-L786), [document_ops.rs:748](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L748), [palette_view.rs:171-177](file:///home/alexis/Development/folio/crates/folio-ui/src/app/palette_view.rs#L171-L177) | `UpdatePopover` is absent from `is_window_modal()` and `is_pane_popup()`. `open_overlay()` leaves `focused_editor_pane` set. `open_path_in_pane()` fails to call `focus_editor()`. Escape or `Ctrl+G` drops `Publish`, `ConfirmConvertToMetadata`, and `BlockMenu` cleanup. | Classify `UpdatePopover` in `is_window_modal()`, clear `focused_editor_pane` in `open_overlay()` when `blocks_editor_keyboard()`, return `self.focus_editor()` from `open_path_in_pane()`, and centralize overlay exit cleanup in one `close_overlay()` method. |
| F13 | P2 | [autosave_ops.rs:1129-1148](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1129-L1148), [document_ops.rs:146-179](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L146-L179), [update.rs:577-587](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L577-L587), [app_state.rs:144-167](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs#L144-L167) | Parallel close paths (`finish_close_tab` vs `prune_orphaned_tab_models`, plus `TabDropOn` missing prune) leak `doc_usage_tags`, `cpu_doc_cache` panes, `screenplay_pagination_worker` docs, and unbounded media/favicon caches. | Route `finish_close_tab`, `ClosePane`, `KeepOnlyPane`, and `TabDropOn` through one cleanup function, delete `doc_usage_tags` on doc close, and add LRU caps to `image_cache`, `video_cache`, `image_dimensions`, and `favicon_handles`. |
| F14 | P2 | [motion.rs:643-673](file:///home/alexis/Development/folio/crates/folio-ui/src/motion.rs#L643-L673), [motion_ops.rs:180-221](file:///home/alexis/Development/folio/crates/folio-ui/src/app/motion_ops.rs#L180-L221), [update.rs:66-78](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L66-L78) | Pane-keyed animations bleed across tab switches. `focus_veil_needs_pointer_wake()` floods `FocusVeilWake` during wake-up. `arm_focus_veil()` respawns a timer subscription on every keystroke while veiled. Recursive `self.update()` double-runs post-update syncs. | Cancel pane/tab animations in `on_active_document_changed()`. Check `self.focus_veil.target() < 0.995` for pointer wake. Skip re-arming while already veiled. Call `dispatch_update()` internally instead of re-entering `self.update()`. |
| F15 | P2 | [document_ops.rs:320-360](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L320-L360) | `visible_media_for_tab()` fast-path check requires `!visible_images.is_empty() || !visible_videos.is_empty()`, so every text-only document misses the fast path and locks `tab.doc` plus calls `visible_blocks` on every `view()` frame. | Add an `O(1)` media-block count summary on `BlockSumTree` (or track `last_drawn_media_version`) so text-only documents return empty vectors in `O(1)` without locking `tab.doc`. |
| F16 | P2 | [mod.rs:1291](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs#L1291), [search_ops.rs:778-795](file:///home/alexis/Development/folio/crates/folio-ui/src/app/search_ops.rs#L778-L795), [update.rs:1019-1025](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L1019-L1025), [update_actions.rs:1006](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L1006) | Single-owner derived-view and mutation drift: 3 `open.headings` builders, `finalize_search_mutation` skipping `mark_document_dirty` steps, `StepMeasure` skipping `apply_typography_change`, dropped favicon `Task`s, and jump paths skipping convergence recenter. | Route each concern through its single owner (`refresh_active_outline`, `mark_document_dirty`, `apply_typography_change`, shared `jump_active_pane_to_block`), return the `Task` from `refresh_bookmarks_drawer_cache()`, and close `Publish` only when no provider remains available. |
| F17 | P2 | [citations_ops.rs:195-206](file:///home/alexis/Development/folio/crates/folio-ui/src/app/citations_ops.rs#L195-L206), [citations_ops.rs:314-323](file:///home/alexis/Development/folio/crates/folio-ui/src/app/citations_ops.rs#L314-L323), [update_actions.rs:996-1000](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L996-L1000) | Startup synchronously loads every stored favicon blob from SQLite into RAM, and citation usage/metadata patches clone the entire `CitationSearchIndex` on the UI thread inside `rcu`. | Lazy-load favicons on demand via `queue_missing_favicons`, and build updated `Arc<CitationSearchIndex>` snapshots on the `store_writer` thread before swapping on the UI thread. |
| F18 | P2 | [titlebar.rs:154-175](file:///home/alexis/Development/folio/crates/folio-ui/src/app/titlebar.rs#L154-L175) | `view_base_shell` conditionally pushes the left drawer before `center_col`, shifting `center_col`'s Iced widget-tree child index whenever the left sidebar opens or closes. | Always mount a fixed 3-slot `main_row` (`[left_slot, center_col, right_slot]`) using zero-width `space::horizontal().width(0)` placeholders when a drawer is hidden. |
| F19 | P2 | [mod.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs), [integrations_ops.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs), [update_actions.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs), [autosave_ops.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs) | Four `app/` files sit within 9 to 93 lines of the 1,500-line compile-time build gate (`mod.rs` is at 1,491 / 1,500), and ten more files exceed 1,070 lines. | Split `mod.rs` (messages, types, boot), `integrations_ops.rs` (atproto auth vs publish orchestration), `update_actions.rs` (citations vs editing/spell), and `autosave_ops.rs` (recovery/disk I/O vs close confirmation) along knowledge boundaries. |
| F20 | P2 | [app_state.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs), [overlay_state.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs), [update.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs) | `FolioApp` leaks mutable state across 30+ temporal-decomposition modules (Ousterhout information leakage and User missing state-transition boundaries), and `overlay_state.rs` contains 787 lines of shallow pass-through wrappers. | Encapsulate `DocumentRegistry` (owning `documents` + `tab_models` + `workspace` invariants) behind explicit lifecycle methods, and replace pass-through `ActiveOverlay` helpers with direct enum pattern matching and one `OverlayController` exit hook. |
| F21 | P3 | [match_review.rs:49-289](file:///home/alexis/Development/folio/crates/folio-ui/src/match_review.rs#L49-L289), [match_review.rs:330-390](file:///home/alexis/Development/folio/crates/folio-ui/src/match_review.rs#L330-L390) | Legacy `O(all words)` `DocumentMatchMinimap`, `build_match_minimap_from_doc`, and `compute_match_minimap_layout` have zero production callers in `app/` and form a dead parallel mechanism beside `doc_map`. | Delete `DocumentMatchMinimap`, `build_match_minimap_from_doc`, `compute_match_minimap_layout`, and `SpellingMinimap` after migrating the two legacy tests in `tests/search_replace.rs` and `tests/doc_map.rs` to `UnifiedDocumentMap`. |
| F22 | P3 | [unicode_picker_ops.rs:277-281](file:///home/alexis/Development/folio/crates/folio-ui/src/app/unicode_picker_ops.rs#L277-L281), [palette_view.rs:194-218](file:///home/alexis/Development/folio/crates/folio-ui/src/app/palette_view.rs#L194-L218) | `view_unicode_picker` re-runs fuzzy `rank_unicode_entries` on every `view()` frame. `handle_block_picker_nav` ranks unfiltered `insertable_all()` / `convertible_all()` instead of pane-filtered candidates. | Cache ranked Unicode matches on `UnicodePickerState` when `query` or `category` changes. Pass `insertable_block_types_for_pane` / `convertible_block_types_for_pane` in `handle_block_picker_nav`. |
| F23 | P3 | [motion_ops.rs:180-187](file:///home/alexis/Development/folio/crates/folio-ui/src/app/motion_ops.rs#L180-L187), [metadata_ops.rs:136-152](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L136-L152) | `sync_motion_targets` allocates `Vec<PaneId>` and `Vec<u64>` on every non-motion `update()`. `infer_document_title` calls `collect_heading_locs()` (`O(H log B)`) when only the first H1 heading is needed. | Sync `pane_focus` without heap allocation (small stack array or direct workspace iterator) and add an `O(log B)` `first_heading_loc()` query on `BlockSumTree`. |

---

## Detailed findings

### P0: Critical findings

#### F01: `self.documents` is never pruned on tab or pane close

- Severity: P0
- Files:
  - [autosave_ops.rs:1129-1148](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1129-L1148)
  - [document_ops.rs:146-179](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L146-L179)
  - [update_ops.rs:434-438](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_ops.rs#L434-L438)
  - [metadata_ops.rs:399-418](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L399-L418)
  - [autosave_ops.rs:786-791](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L786-L791)
  - [test_helpers.rs:962-985](file:///home/alexis/Development/folio/crates/folio-ui/src/app/test_helpers.rs#L962-L985)
- Design source: User (parallel mechanism `live_open_doc_ids()` and missing bijection invariant), Ousterhout (missing single-owner close operation).

Verbatim code from [autosave_ops.rs:1129-1148](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1129-L1148):

```rust
    fn finish_close_tab(&mut self, pane_id: PaneId, idx: usize) -> Task<Message> {
        if let Some(removed) = self.workspace.close_tab(pane_id, idx) {
            self.tab_models.remove(&removed.tab_id);
            let still_open = self
                .tab_models
                .values()
                .any(|tab| tab.doc_id == removed.doc_id.0);
            if !still_open {
                self.services.citation_worker.close_doc(removed.doc_id.0);
                self.services
                    .search_worker
                    .remove_doc_ignores(removed.doc_id.0);
                self.session_timer.remove_doc_baseline(removed.doc_id);
                self.media.metadata_secondary_expanded.remove(&removed.doc_id);
            }
        }
        self.status_toast.clear();
        self.on_active_document_changed();
        self.focus_editor()
    }
```

where

- `removed` = the `TabEntry` removed from `self.workspace` at pane `pane_id` and tab index `idx`.
- `self.tab_models` = the map from `TabId` to `LiveTabModel` for all currently open tabs.
- `still_open` = whether any remaining tab in `self.tab_models` still points to `removed.doc_id`.
- `self.documents` = the map from `DocId` to `OpenDocument` (absent from this function and from `prune_orphaned_tab_models`, and `self.documents.remove(...)` does not appear anywhere in `crates/folio-ui/src/`).

Verbatim code from [update_ops.rs:434-438](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_ops.rs#L434-L438):

```rust
        let open_paths: Vec<OsString> = self
            .documents
            .values()
            .filter_map(|doc| doc.path.as_ref().map(|p| p.as_os_str().to_os_string()))
            .collect();
```

where

- `open_paths` = the command-line file paths passed to the relaunched AppImage process.
- `self.documents.values()` = every `OpenDocument` ever opened in the process, including every closed file.

Failure scenario:
1. A user opens three 5M-word manuscripts during a long writing session and closes two of them. Neither `finish_close_tab` nor `prune_orphaned_tab_models` removes the closed `DocId` from `self.documents`. Both full `BlockSumTree` buffers, their `headings`, `screenplay_page_breaks`, and `sidecar` data stay pinned in RAM until the process exits.
2. On every `FolioApp::update` call (including 60 to 120 fps `MotionFrame` ticks), `sync_metadata_abstract_editors` ([metadata_ops.rs:406-418](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L406-L418)) iterates `self.documents.keys()`, so `metadata_editors.retain(...)` never evicts closed documents and the UI thread keeps locking closed documents on every frame.
3. When the user accepts an AppImage update, `restart_updated_appimage` passes every path in `self.documents` to the new process and reopens every file the user closed earlier in the session.
4. `alloc_untitled_slot` ([autosave_ops.rs:853-860](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L853-L860)) scans `self.documents.values()`, so closed untitled slots stay permanently claimed in memory. `find_open_tab_for_path` ([link_ops.rs:149-157](file:///home/alexis/Development/folio/crates/folio-ui/src/app/link_ops.rs#L149-L157)) runs `fs::canonicalize` on closed documents' paths.
5. Tier 2 stateful PBT never detected this leak because `check_internal_invariants` ([test_helpers.rs:962-985](file:///home/alexis/Development/folio/crates/folio-ui/src/app/test_helpers.rs#L962-L985)) asserts `self.tab_models.len() == live_tabs.len()`, then iterates `self.live_open_doc_ids()` without asserting `self.documents.len() == live_open_doc_ids.len()`.

Proposed minimal fix:
1. Remove unreferenced `DocId` entries from `self.documents` inside one shared `reconcile_closed_tabs_and_docs()` method called by `finish_close_tab`, `ClosePane`, `KeepOnlyPane`, and `TabDropOn`.
2. Add an exact bijection assertion in `check_internal_invariants()`:
   `assert_eq!(self.documents.len(), live_docs.len());` and verify every key in `self.documents` is in `live_docs`.
3. Remove `live_open_doc_ids()` once `self.documents.keys()` is authoritative (eliminates the parallel mechanism).

Design cost note: Maintaining `live_open_doc_ids()` as a workaround for stale entries in `self.documents` creates an unknown unknown (Ousterhout): any new feature that reads `self.documents` (like `update_ops.rs` and `metadata_ops.rs`) silently inherits closed documents. Speed cost: unbounded RAM retention and linear per-`update()` lock overhead over every document opened during the session.

---

#### F02: `ClosePane`, `KeepOnlyPane`, and AppImage update restart silently drop unsaved edits

- Severity: P0
- Files:
  - [document_ops.rs:537-547](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L537-L547)
  - [update_ops.rs:425-446](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_ops.rs#L425-L446)
  - [autosave_ops.rs:1150-1165](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1150-L1165)

Verbatim code from [document_ops.rs:537-547](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L537-L547):

```rust
            EditorCommand::ClosePane => {
                if self.workspace.close_pane(pid) {
                    self.prune_orphaned_tab_models();
                    self.on_active_document_changed();
                }
            }
            EditorCommand::KeepOnlyPane => {
                self.workspace.keep_only_pane(pid);
                self.prune_orphaned_tab_models();
                self.on_active_document_changed();
            }
```

where

- `pid` = the `PaneId` that received `C-x 0` (`ClosePane`) or `C-x 1` (`KeepOnlyPane`).
- `self.workspace.close_pane(pid)` = destroys pane `pid` and all of its tabs immediately without checking dirty state.
- `self.workspace.keep_only_pane(pid)` = destroys every other pane and all of their tabs immediately without checking dirty state.

Verbatim code from [update_ops.rs:425-446](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_ops.rs#L425-L446):

```rust
    fn restart_updated_appimage(&mut self) -> Task<Message> {
        ...
        // Flush every pending autosave so open buffers recover cleanly on the next launch.
        self.flush_autosave_worker_sync();
        let open_paths: Vec<OsString> = self
            .documents
            .values()
            .filter_map(|doc| doc.path.as_ref().map(|p| p.as_os_str().to_os_string()))
            .collect();
        match relaunch_appimage(&cfg.appimage_path, &open_paths) {
            Ok(()) => iced::exit(),
            ...
        }
    }
```

where

- `self.flush_autosave_worker_sync()` = drains commands already sent to `self.autosave_worker`, without queuing dirty documents whose 1 s debounce deadline (`AUTOSAVE_FLUSH_DELAY_MS`) has not elapsed or when `autosave_enabled == false`.

Failure scenario:
1. A user splits the workspace, opens a new file or untitled draft in Pane B, edits it with `autosave_enabled == false` (or within 1 s of typing), and presses `C-x 0` (`ClosePane`) or `C-x 1` (`KeepOnlyPane` from Pane A).
2. No `UnsavedChangesConfirm` dialog opens. The tabs in the closed pane vanish. Because `collect_open_dirty_summaries()` ([autosave_ops.rs:1150-1165](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1150-L1165)) only inspects live workspace tabs, closing the window later does not warn the user either. Unsaved edits are lost, and any previously written autosave `.md`/`.meta` files remain orphaned on disk to unexpectedly recover stale edits on a later launch.
3. Separately, a user types an edit and immediately clicks "Restart to update" in the update popover. Because the 1 s autosave flush delay has not expired (or autosave is disabled), `flush_autosave_worker_sync()` writes nothing to disk and `iced::exit()` terminates the process, losing the edit.

Proposed minimal fix:
1. Add `PendingCloseAction::ClosePane(PaneId)` and `PendingCloseAction::KeepOnlyPane(PaneId)` to `autosave_ops.rs`. Collect every `DocId` whose last live tab belongs to the pane(s) being closed and whose `autosave_state.is_dirty()` is `true`. Open `ActiveOverlay::UnsavedChangesConfirm` if non-empty, reusing the existing save/discard/cancel flow.
2. In `restart_updated_appimage()`: if `autosave_enabled` is `true`, force-enqueue snapshots for every dirty live document regardless of `AUTOSAVE_FLUSH_DELAY_MS` before calling `flush_autosave_worker_sync()`. If `autosave_enabled` is `false` and dirty live documents exist, open `UnsavedChangesConfirm` with a `PendingCloseAction::RestartAppImage` variant.

---

#### F03: Video playback sessions keyed by `(PaneId, block_idx)` cause stuck 30 fps idle CPU and cross-tab frame bleed

- Severity: P0
- Files:
  - [app_state.rs:149](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs#L149)
  - [video_ops.rs:100-110](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L100-L110)
  - [video_ops.rs:186-198](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L186-L198)
  - [mod.rs:1159-1164](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs#L1159-L1164)

Verbatim code from [app_state.rs:145-153](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs#L145-L153):

```rust
pub(crate) struct MediaState {
    ...
    pub(super) video_players: HashMap<(PaneId, usize), VideoPlaybackSession>,
    ...
}
```

Verbatim code from [video_ops.rs:186-198](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L186-L198):

```rust
    pub(super) fn view_video_overlay<'a>(
        &'a self,
        pane_id: PaneId,
        rect: &VisibleVideoRect,
        loaded: &'a LoadedVideo,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let session = self.media.video_players.get(&(pane_id, rect.block_idx));
        let is_playing = session.is_some_and(VideoPlaybackSession::is_playing);
        let is_muted = session.is_some_and(VideoPlaybackSession::is_muted);
        let pos_secs = session.map_or(0.0, VideoPlaybackSession::position_secs);
        let dur_secs = loaded.meta.duration_secs.max(0.0);
        let frame_handle = session.map_or(&loaded.poster, VideoPlaybackSession::current_frame);
```

where

- `video_players` = map from `(PaneId, block_idx)` to a live `VideoPlaybackSession` holding decoded frames and a `playing: bool` flag.
- `rect.block_idx` = the volatile 0-based index of the video block in the document.
- `loaded` = the `LoadedVideo` metadata and poster frame for the currently visible video block.

Failure scenario:
1. A user plays a video at `block_idx = 5` in Pane 1. Then the user presses Enter above block 5, shifting the video block to `block_idx = 6` (or deletes the video block, or closes the tab).
2. `media.video_players` still holds the playing `VideoPlaybackSession` under `(PaneId(1), 5)`. No UI control renders at index 5 anymore, so the user cannot pause it.
3. `has_playing_video()` returns `true` forever, keeping the `iced::time::every(Duration::from_millis(33))` subscription ([mod.rs:1159-1164](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs#L1159-L1164)) firing `VideoPlaybackTick` at 30 fps indefinitely. Idle CPU never returns to zero.
4. Separately, a user pauses Video A at `block_idx = 2` in Tab 1, then switches to Tab 2 in the same pane where Video B also sits at `block_idx = 2`. `view_video_overlay` looks up `(pane_id, 2)` without checking `session.path() == loaded.path`, rendering Video A's decoded frame and playback timestamp over Video B's block.

Proposed minimal fix:
1. Key `media.video_players` by `(TabId, u64)` where the second element is the stable `Block::id`.
2. In `view_video_overlay`, look up `(tab_id, rect.block_id)` and filter `.filter(|s| s.path() == loaded.path)`.
3. Prune `video_players` by live `TabId`s inside the unified tab/pane close path, pause all sessions in `on_active_document_changed()`, and prune sessions whose `BlockId` no longer resolves to a `Video` block on `VideoPlaybackTick`.

Design source: User ("Make classes of bugs impossible": use a stable handle `BlockId` and `TabId` instead of a volatile raw index `block_idx` and pane slot).

---

### P1: High findings

#### F04: `focus_filter.rs` breaks `O(viewport)` on step and on every `view()` frame

- Severity: P1
- Files:
  - [focus_filter.rs:64-168](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L64-L168)
  - [focus_filter.rs:281-292](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L281-L292)
  - [focus_filter.rs:350-375](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L350-L375)
  - [focus_filter.rs:494-542](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L494-L542)

Verbatim code from [focus_filter.rs:360-367](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L360-L367):

```rust
        let target = doc_handle.read(|doc| {
            let (turns, _, _) = collect_turns_in_range(doc, 0..doc.block_count(), &filter);
            let jump = next_turn_target(&turns, cur_block, delta)?;
            let vh = f64::from(tab.last_viewport_height.max(160.0));
            let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
            let target_y = (doc.block_y_offset(jump) - vh * 0.28).clamp(0.0, max_scroll);
            Some((doc.clamp_pos(DocPos::new(jump, 0)), target_y))
        });
```

Verbatim code from [focus_filter.rs:494-534](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L494-L534):

```rust
        let mut turn_blocks: Vec<usize> = entity
            .declared_occurrences
            .iter()
            .map(|o| o.block_idx)
            .chain(entity.prose_hits.iter().map(|h| h.block_idx))
            .collect();
        turn_blocks.sort_unstable();
        turn_blocks.dedup();
        ...
        let (turns, count, unit) = tab.doc.read(|doc| {
            let total = doc.block_count();
            let range = if total <= VIEW_SCAN_WINDOW_BLOCKS {
                0..total
            } else {
                let half = VIEW_SCAN_WINDOW_BLOCKS / 2;
                let lo = cur_block.saturating_sub(half);
                lo..(lo + VIEW_SCAN_WINDOW_BLOCKS).min(total)
            };
            collect_turns_in_range(doc, range, filter)
        });
```

where

- `collect_turns_in_range` = scans `range` by calling `doc.block(idx)` (`O(log B)` per block) and parsing entity tags or checking `BlockFlags` on every block in `range`.
- `VIEW_SCAN_WINDOW_BLOCKS` = `8,192` blocks.
- `focus_filter_bar_counts` = called inside `view_pane_focus_filter_bar` on every `FolioApp::view()` render while a `FocusFilter` is active.
- `turn_blocks` = freshly allocated, sorted, and deduplicated `Vec<usize>` built on every `view()` frame even when `entity_cache` is ready.

Failure scenario:
1. On a 650,000-block manuscript with a `FocusFilter` active, clicking Next or Previous in the focus filter bar runs `collect_turns_in_range(doc, 0..650_000, &filter)` synchronously on the UI thread (`O(B log B)` via `block(idx)` instead of `iter_blocks`, plus string scanning on every block), freezing the UI for hundreds of milliseconds to seconds.
2. While typing with `FocusFilter::Entity` active, `entity_worker.has_pending_work()` is `true`, so `cached_entity_bar_counts` returns `None` and `view()` falls back to scanning `8,192` blocks via `doc.block(i)` on every keystroke and every 60 to 120 fps `MotionFrame`.
3. With `FocusFilter::Flags` active, `view()` always scans up to `8,192` blocks on every single frame, and its count silently becomes wrong (truncated to the local window) on documents larger than 8,192 blocks.
4. Even when `entity_cache` is settled, `cached_entity_bar_counts` allocates and sorts all `declared_occurrences + prose_hits` for that entity on every single `view()` render.

Proposed minimal fix:
1. For `FocusFilter::Entity`, precompute a sorted, deduplicated `Arc<[usize]>` of turn block indices per `EntityStats` inside `EntityWorker` (off-thread on `BlockEvalPool`). Use `binary_search` / `partition_point` in both `step_active_focus_filter` and `view_pane_focus_filter_bar` (`O(log H)`, zero allocations in `view()`). While `entity_worker.has_pending_work()` is `true`, serve the previous cached snapshot instead of scanning `8,192` blocks on the UI thread.
2. For `FocusFilter::Flags`, either expose a flag-count bitmask in `BlockSumTree`'s node summary (`O(log B)` next/prev flagged block and `O(1)` total count) or cache the sparse flagged-block index in `DocumentBuffer` (maintained incrementally on `toggle_block_flag`, `push_block_comment`, and block delete/move) so stepping and bar counts are `O(log F)` with zero `view()` scans.
3. In `detect_entity_at_caret` ([focus_filter.rs:281-292](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L281-L292)), use `partition_point` on each entity's sorted `prose_hits` instead of linear `.iter().any(...)`.

---

#### F05: `entities_inspector.rs` runs uncached full-document entity indexing on the UI thread and locks `open.doc` up to 80 times per `view()` frame

- Severity: P1
- Files:
  - [entities_inspector.rs:469](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L469)
  - [entities_inspector.rs:525](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L525)
  - [entities_inspector.rs:820-882](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L820-L882)
  - Verified implementation in [rename.rs:63-91](file:///home/alexis/Development/folio/crates/folio-core/src/entity_index/rename.rs#L63-L91) and [rename.rs:141-195](file:///home/alexis/Development/folio/crates/folio-core/src/entity_index/rename.rs#L141-L195).

Verbatim code from [entities_inspector.rs:469-470](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L469-L470) and [entities_inspector.rs:522-529](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L522-L529):

```rust
        let mentions = find_entity_prose_mentions(&doc_snap, &canonical);
        let prose_rows = group_prose_mentions_by_block(mentions);
```

```rust
        let replacements = if let Some(ref old_name) = ed.old_canonical
            && is_rename
        {
            plan_entity_rename(&snap, old_name, &new_name, &ed.selected_prose_blocks)
                .text_replacements
        } else {
            Vec::new()
        };
```

Verbatim code from [entities_inspector.rs:820-850](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L820-L850):

```rust
    fn view_entity_occurrences(&self, entity: &EntityStats) -> Element<'_, Message> {
        ...
        for occ in &entity.declared_occurrences { ... jumps.push((occ.block_idx, label)); }
        for hit in &entity.prose_hits {
            jumps.push((hit.block_idx, "Prose"));
        }
        jumps.sort_by_key(|(b, _)| *b);
        jumps.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        ...
        for (idx, (block_idx, kind_label)) in jumps.into_iter().take(MAX_RENDERED_OCCURRENCE_ROWS).enumerate() {
            let preview = self.occurrence_block_preview(block_idx);
```

where

- `find_entity_prose_mentions(&doc_snap, &canonical)` = calls `compute_entity_index_uncached(0, snapshot)` in `folio-core`, building a fresh Aho-Corasick automaton and scanning all `B` blocks synchronously on the UI thread.
- `plan_entity_rename(&snap, ...)` = calls `compute_entity_index_uncached(0, snapshot)` AND then runs a second `0..B` loop over `snapshot.iter_blocks(...)` synchronously on the UI thread.
- `MAX_RENDERED_OCCURRENCE_ROWS` = `80` rows.
- `self.occurrence_block_preview(block_idx)` = acquires `open.doc.read(...)`, fetches `doc.block(block_idx)`, allocates a `String`, and calls `truncate(...)` (which runs `s.chars().count()` across the entire block string).

Failure scenario:
1. On a 650,000-block manuscript, clicking "Edit" on an entity runs full uncached entity indexing across the entire manuscript on the UI thread, freezing the window even though `self.services.entity_cache` already computed the exact `prose_hits` off-thread.
2. Clicking "Save" to rename the entity runs `compute_entity_index_uncached` a second time plus another `0..B` pass synchronously on the UI thread.
3. While any entity is expanded in the Right Inspector, every keystroke, pointer move, or 60 to 120 fps `MotionFrame` calls `view_entity_occurrences`, allocating and sorting every mention across the whole manuscript and locking `open.doc` up to 80 separate times per frame.

Proposed minimal fix:
1. Build `EditEntityModalState::prose_rows` directly from `entity_cache.snapshot().find_entity(&canonical).prose_hits` (only fetching snippets for those matching block indices, or running a background `Task::perform` when the cache is stale).
2. Run `plan_entity_rename` on a background thread (`Task::perform` on an `Arc`-cheap `DocumentSnapshot`, passing `expected_version` and discarding or rebasing if the doc mutated during planning) or reuse the cached `EntityStats` occurrence indices so only matching blocks are visited.
3. Cache the first 80 occurrence `(block_idx, kind_label, preview)` tuples in `EntitiesInspectorState`, invalidated only when `(active_doc_id, entity_cache.revision(), selected_entity)` changes.

---

#### F06: Global keyboard shortcuts pierce blocking modals and break Emacs `Ctrl+H`

- Severity: P1
- Files:
  - [widgets.rs:394-434](file:///home/alexis/Development/folio/crates/folio-ui/src/app/widgets.rs#L394-L434)
  - [widgets.rs:772-791](file:///home/alexis/Development/folio/crates/folio-ui/src/app/widgets.rs#L772-L791)
  - [mod.rs:1166-1193](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs#L1166-L1193)

Verbatim code from [widgets.rs:394-434](file:///home/alexis/Development/folio/crates/folio-ui/src/app/widgets.rs#L394-L434):

```rust
fn classify_key_press(press: &KeyPressView<'_>, ctx: ShortcutContext) -> ShortcutDispatch {
    if is_escape_press(press) {
        return if ctx.has_dismissable_overlay {
            ShortcutDispatch::Intercept(Message::DismissOverlay)
        } else {
            ShortcutDispatch::PassThrough
        };
    }
    if let Some(dispatch) = map_global_palette_hotkey(press, ctx.keymap_mode) {
        return dispatch;
    }
    ...
    if let Some(msg) = map_global_function_key(press) {
        return ShortcutDispatch::Intercept(msg);
    }
    if let Some(dispatch) = map_global_save_shortcut(press, ctx.keymap_mode) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_quit_shortcut(press) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_unicode_shortcut(press) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_workbench_shortcut(press) {
        return dispatch;
    }
    map_global_search_shortcut(press).unwrap_or(ShortcutDispatch::PassThrough)
}
```

Verbatim code from [widgets.rs:772-791](file:///home/alexis/Development/folio/crates/folio-ui/src/app/widgets.rs#L772-L791):

```rust
fn map_global_search_shortcut(press: &KeyPressView<'_>) -> Option<ShortcutDispatch> {
    if !(press.modifiers.control() || press.modifiers.logo()) || press.modifiers.alt() {
        return None;
    }
    let replace = if press.modifiers.shift()
        && matches_ascii_letter(press, 'f', keyboard::key::Code::KeyF)
    {
        false
    } else if matches_ascii_letter(press, 'h', keyboard::key::Code::KeyH) {
        true
    } else {
        return None;
    };
    if press.repeat {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(Message::OpenSearchPanel {
        replace,
    }))
}
```

where

- `ctx` = `ShortcutContext` carrying `keymap_mode`, `has_dismissable_overlay`, `command_palette_open`, and `block_menu_open` (it has no `blocking_modal_open` field).
- `map_global_palette_hotkey` = intercepts `Ctrl+Shift+P` / `M-x` and opens `ActiveOverlay::CommandPalette`.
- `map_global_unicode_shortcut` = intercepts `Ctrl+.` and opens `ActiveOverlay::UnicodePicker`.
- `map_global_function_key` = intercepts `F3` / `Shift+F3` / `F7` and runs search/spell focus navigation.
- `map_global_search_shortcut` = intercepts `Ctrl+Shift+F` and `Ctrl+H` without checking `ctx.keymap_mode`.

Failure scenario:
1. A user attempts to quit with unsaved changes, opening `ActiveOverlay::UnsavedChangesConfirm`. While that modal is open, pressing `Ctrl+Shift+P`, `Ctrl+.`, or `Ctrl+Shift+F` calls `open_overlay(...)`, silently overwriting and destroying `UnsavedChangesConfirm` (leaving the pending quit or close cancelled without user consent).
2. While `Settings`, `CitationEditor`, `EditEntity`, `Publish`, or `SubstackWizard` is open, pressing `F3` or `F7` jumps the editor behind the modal and calls `focus_editor()`, moving keyboard focus behind the active modal dialog.
3. While typing inside `Settings`, `CitationEditor`, or the editor in Emacs mode, pressing `Ctrl+H` (Emacs help or backward-delete-char) is unconditionally intercepted at the window level and opens the Find & Replace sidebar instead of reaching the Emacs keymap or text input.

Proposed minimal fix:
1. Add `blocking_modal_open: bool` to `ShortcutContext` (`self.overlay.is_blocking_modal()`, true for `UnsavedChangesConfirm`, `Settings`, `CitationEditor`, `EditEntity`, `Publish`, `SubstackWizard`, `ConfirmConvertToMetadata`). When `ctx.blocking_modal_open` is `true`, allow only `Escape` (and `Ctrl+Q` / `Cmd+Q` if desired outside `UnsavedChangesConfirm`) and return `ShortcutDispatch::PassThrough` for all other global hotkeys.
2. Pass `ctx.keymap_mode` into `map_global_search_shortcut` and match `Ctrl+H` only when `keymap_mode == KeymapMode::Cua` (or `press.modifiers.logo()` on macOS).

---

#### F07: `sync_metadata_abstract_editors` locks every open and closed document and clones `DocumentMetadata` on every `update()`

- Severity: P1
- Files:
  - [update.rs:66-78](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L66-L78)
  - [metadata_ops.rs:399-443](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L399-L443)

Verbatim code from [update.rs:66-78](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L66-L78):

```rust
    pub fn update(&mut self, message: Message) -> Task<Message> {
        let was_overlay_open = !matches!(self.overlay, ActiveOverlay::None);
        let is_motion_tick = matches!(
            message,
            Message::MotionFrame(_) | Message::FocusVeilTimeout | Message::FocusVeilWake
        );
        let task = self.dispatch_update(message);
        self.sync_metadata_abstract_editors();
        if !is_motion_tick {
            self.sync_motion_targets(was_overlay_open);
        }
        task
    }
```

Verbatim code from [metadata_ops.rs:406-428](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L406-L428):

```rust
        let doc_ids: Vec<DocId> = self.documents.keys().copied().collect();
        for doc_id in doc_ids {
            let Some(open) = self.documents.get(&doc_id) else {
                continue;
            };
            let state = open.doc.read(|doc| {
                let idx = doc.metadata_block_index()?;
                let blk = doc.block(idx);
                let BlockData::DocumentMetadata(meta) = &blk.data else {
                    return None;
                };
                Some((blk.id, doc.version(), (**meta).clone()))
            });
            let Some((block_id, version, meta)) = state else {
                self.media.metadata_editors.remove(&doc_id);
                continue;
            };
            let up_to_date = self
                .media
                .metadata_editors
                .get(&doc_id)
                .is_some_and(|c| c.block_id == block_id && c.doc_version == version);
```

where

- `is_motion_tick` = `true` for 60 to 120 fps `MotionFrame` animation ticks and Focus Veil events. Note that `self.sync_metadata_abstract_editors()` runs outside the `if !is_motion_tick` guard.
- `doc_ids` = heap-allocated `Vec<DocId>` of every document in `self.documents` (including leaked closed documents from F01).
- `(**meta).clone()` = deep clone of all 13 `String` fields and entity lists in `DocumentMetadata`, executed unconditionally BEFORE checking `up_to_date`.

Failure scenario:
1. Every animation frame (60 to 120 times per second), every mouse hover message, every scroll tick, and every keystroke allocates `Vec<DocId>`, acquires the `RwLock` on every document in `self.documents`, and deep-clones `DocumentMetadata` (including multi-paragraph `abstract_text`, `contact`, and `entities` vectors) for every document that has a metadata card, only to discard the clone 5 lines later when `up_to_date` is `true`.
2. Even when only one paragraph in the body changed, `doc.version()` incremented, so `up_to_date` becomes `false` on every single keystroke in a document with metadata, reconstructing two fresh `iced::widget::text_editor::Content` instances from `abstract_text` and `contact` on every single character typed.

Proposed minimal fix:
1. Remove `self.sync_metadata_abstract_editors()` from `FolioApp::update()`. Call it only on document open, metadata mutation, undo/redo, and `on_active_document_changed()`.
2. Key cache freshness on `blk.generation` (which only increments when the metadata block itself changes, not when body paragraphs change) instead of `doc.version()`.
3. Check `(blk.id, blk.generation)` against `cached` inside `open.doc.read(...)` BEFORE cloning `DocumentMetadata`.

---

#### F08: `refresh_active_doc_map` runs `O(issues)` spelling rebuilds on every keystroke and when the left sidebar is closed

- Severity: P1
- Files:
  - [update.rs:416-423](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L416-L423)
  - [document_ops.rs:783-869](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L783-L869)
  - [metadata_ops.rs:253](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L253), [metadata_ops.rs:392](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L392), [metadata_ops.rs:593](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L593), [metadata_ops.rs:659](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L659)
  - [margin_comments.rs:909](file:///home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs#L909), [margin_comments.rs:1077](file:///home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs#L1077)
  - Verified implementation in [virtual_map.rs:118-154](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_map/virtual_map.rs#L118-L154).

Verbatim code from [update.rs:416-423](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L416-L423):

```rust
            WorkerEvent::SpellUpdated { .. } => {
                self.refresh_active_doc_map();
                self.reconcile_focused_spell_issue();
                if self.settings.panels.outline_open {
                    self.refresh_active_outline();
                }
                Task::none()
            }
```

Verbatim code from [document_ops.rs:795-835](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L795-L835):

```rust
        let mut aspects =
            std::collections::HashMap::with_capacity(self.media.image_cache.len() + self.media.video_cache.len());
        for (path, cached) in &self.media.image_cache { ... }
        for (path, loaded) in &self.media.video_cache { ... }
        ...
        let (matches, secondary_matches) = match self.settings.left_drawer_tab {
            LeftDrawer::Outline => {
                ...
                let secondary = if spell_active {
                    let issues = self.services.spell_cache.doc_issues();
                    DocumentMapMatches::from_spell_issues(
                        &issues,
                        self.services.spell_cache.revision().max(1),
                    )
                } else { ... };
                (primary, secondary)
            }
```

where

- `WorkerEvent::SpellUpdated { .. }` = ignores `doc_id` and unconditionally calls `self.refresh_active_doc_map()` even when `self.settings.panels.outline_open == false`.
- `DocumentMapMatches::from_spell_issues(&issues, ...)` = iterates every `DocSpellIssue` across the entire document (`O(issues)`), allocating fresh `Vec<SearchMatchSpan>` and `Vec<BlockMatchRun>`.
- `aspects` = a fresh `HashMap<String, u16>` cloned from every entry in `image_cache` and `video_cache` on every call.

Failure scenario:
1. A user works on a large manuscript with 50,000 misspelled proper nouns or technical terms, with the left Outline sidebar closed. Every spellcheck wave from `SpellWorker` delivers `WorkerEvent::SpellUpdated`, triggering `from_spell_issues` over all 50,000 issues on the UI thread even though no document map is visible.
2. When the left Outline sidebar is open, every keystroke that triggers `refresh_active_outline()` calls `refresh_active_doc_map()` (because `doc.version()` changed), re-running `from_spell_issues` over all 50,000 issues AND cloning every image aspect ratio on the UI thread even though `spell_cache.revision()` did not change.

Proposed minimal fix:
1. Guard `refresh_active_doc_map()` at entry with `if !self.settings.panels.outline_open { self.doc_map.key = None; return; }` (and always refresh when opening the left drawer in `ToggleOutline` / `on_left_drawer_activated`).
2. Match `WorkerEvent::SpellUpdated { doc_id }` and ignore events where `self.active_doc_id() != Some(DocId(doc_id))`.
3. Cache `Arc<DocumentMapMatches>` for spelling keyed by `(doc_id, spell_cache.revision())` (or produce `DocumentMapMatches` directly inside `SpellWorker` alongside `doc_issues`), and maintain a persistent `Arc<HashMap<String, u16>>` for `image_aspects` updated only when media loads.

---

#### F09: Nine pane-focus and tab-switch paths bypass `on_active_document_changed()`

- Severity: P1
- Files:
  - Direct raw writes with zero worker/view sync:
    - [metadata_ops.rs:533](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L533) (`ToggleSecondarySection`)
    - [metadata_ops.rs:556](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L556) (`apply_metadata_mutation`)
    - [metadata_ops.rs:605](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L605) (`apply_metadata_editor_action`)
    - [margin_comments.rs:890](file:///home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs#L890) (`toggle_flag_on_block`)
    - [margin_comments.rs:953](file:///home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs#L953) (`open_margin_comment_editor`)
  - Partial sync (calls `sync_active_document_views()`, skipping `on_active_document_changed()`):
    - [update.rs:543-564](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L543-L564) (`TabDragStart`)
    - [update_actions.rs:331-336](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L331-L336) (`OpenInsertPicker`)
    - [update_actions.rs:617-621](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L617-L621) (`BlockGripperPress`)
    - [doc_signals.rs:695-699](file:///home/alexis/Development/folio/crates/folio-ui/src/app/doc_signals.rs#L695-L699) (`BlockSelectionMenuRequested`)
    - [doc_signals.rs:741-745](file:///home/alexis/Development/folio/crates/folio-ui/src/app/doc_signals.rs#L741-L745) (`ContextMenuRequested`)
  - Unfocused pane canvas click reading wrong cache:
    - [entities_inspector.rs:269-295](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L269-L295) (`inspect_entity_from_canvas`)
- Design source: User (single-owner transition rule: put a change that keeps several stocks in step behind one method that owns it), Ousterhout (information leakage).

Verbatim code from [metadata_ops.rs:532-547](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L532-L547) and [margin_comments.rs:883-891](file:///home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs#L883-L891):

```rust
            MetadataAction::ToggleSecondarySection { pane_id, doc_id } => {
                self.workspace.focused_pane = pane_id;
                let entry = self
                    .media
                    .metadata_secondary_expanded
                    .entry(doc_id)
                    .or_insert(false);
```

```rust
    fn toggle_flag_on_block(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        flag: BlockFlags,
    ) -> Task<Message> {
        self.overlay.close_block_menu();
        self.workspace.focused_pane = pane_id;
```

Verbatim code from [entities_inspector.rs:269-295](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L269-L295):

```rust
    pub(super) fn inspect_entity_from_canvas(
        &mut self,
        pane_id: PaneId,
        entity_name: &str,
    ) -> Task<Message> {
        ...
        let resolved = self
            .services
            .entity_cache
            .snapshot()
            .find_entity(entity_name)
            .map_or_else(|| entity_name.trim().to_owned(), |e| e.canonical_name.clone());
```

where

- `self.workspace.focused_pane` = public field on `WorkspaceLayout` holding the currently focused `PaneId`.
- `on_active_document_changed()` = the single-owner switch handler that cancels in-flight spell fix-all jobs, clears transient entity inspector state, pauses video playback, clears hover chrome, updates `DocumentIndexHub`, and refreshes Outline, Search, Spelling, Citations, and Entities.
- `self.services.entity_cache` = single active-document cache populated for `self.workspace.focused_pane`, NOT for an unfocused `pane_id`.

Failure scenario:
1. In a split workspace (Doc A focused in Pane 1, Doc B in Pane 2), the user clicks a metadata field, expands metadata secondary fields, toggles a margin flag, or opens a margin comment in Pane 2. `focused_pane` switches to Pane 2, but `DocumentIndexHub`, Outline, Search, Spelling, Citations, and Entities remain bound to Doc A. All sidebars now show Doc A while the titlebar and focus ring show Doc B.
2. In the same split workspace, clicking an `[[Entity]]` link on Pane 2's canvas calls `inspect_entity_from_canvas(pane_2, name)` without focusing Pane 2. It looks up `name` inside Doc A's `entity_cache`, and opens the Entities inspector displaying Doc A's entities instead of Doc B's.
3. Starting a tab drag in Pane 2 (`TabDragStart`) or clicking a gripper/context menu in Pane 2 skips `cancel_spell_fix_all_internal`, `clear_entities_inspector_transient`, and pausing playing video sessions.

Proposed minimal fix:
1. Make `WorkspaceLayout::focused_pane` private (read via `focused_pane(&self) -> PaneId`, mutated only via `focus_pane(&mut self, id: PaneId) -> bool`).
2. Add `FolioApp::focus_pane_and_sync(&mut self, pane_id: PaneId)` that calls `if self.workspace.focus_pane(pane_id) { self.on_active_document_changed(); }`. Replace all 10 raw/partial focus sites and `inspect_entity_from_canvas` with `self.focus_pane_and_sync(pane_id)`.

Design cost note: Every new pane-scoped mouse or widget action must remember to check whether `pane_id != focused_pane` and call `on_active_document_changed()`. Hiding `focused_pane` behind one flow makes this entire class of split-pane desync bugs impossible to compile (User).

---

#### F10: Synchronous `O(B)` document extraction and blocking disk/media I/O on the UI thread

- Severity: P1
- Files:
  - [integrations_ops.rs:1173](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs#L1173), [integrations_ops.rs:1265](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs#L1265) (`extract_common_publish_doc` twice on UI thread)
  - [block_export.rs:205-214](file:///home/alexis/Development/folio/crates/folio-ui/src/app/block_export.rs#L205-L214) (unconditional `O(B)` `iter_blocks`)
  - [autosave_ops.rs:295-363](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L295-L363) (synchronous `fs::read` + `sha256_hex` + full Markdown parse)
  - [autosave_ops.rs:817](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L817), [autosave_ops.rs:1051](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1051), [autosave_ops.rs:1060](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1060) (`autosave_worker.flush_sync()` blocking UI thread)
  - [video_ops.rs:59-75](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L59-L75) (`probe_and_decode_poster` on UI thread)
  - [document_ops.rs:187-300](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L187-L300) (`fs::read`, `image::image_dimensions`, `is_file` on UI thread during scroll and open)

Verbatim code from [integrations_ops.rs:1171-1174](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs#L1171-L1174):

```rust
        let snapshot = open.doc.read(|doc| doc.snapshot());
        let doc_dir = open.path.as_deref().and_then(Path::parent);
        let common = extract_common_publish_doc(&snapshot, doc_dir, &open.title);
        let substack_notice = analyze_substack_conversions(&common).summary_label();
```

Verbatim code from [block_export.rs:201-216](file:///home/alexis/Development/folio/crates/folio-ui/src/app/block_export.rs#L201-L216):

```rust
        let mut records = self.citation_records_for_doc(doc_id);
        let cite_out = self.services.citation_cache.doc_output(doc_id.0);
        let mut formatted = cite_out.formatted.clone();

        let fallback_entries: Vec<(String, String)> = open.doc.read(|doc| {
            doc.iter_blocks(0..doc.block_count())
                .filter_map(|b| match &b.data {
                    BlockData::BibliographyEntry { cite_key, text } => {
                        Some((cite_key.clone(), text.to_string()))
                    }
                    _ => None,
                })
                .collect()
        });

        if formatted.entries.is_empty() && !fallback_entries.is_empty() {
```

Verbatim code from [video_ops.rs:59-75](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L59-L75):

```rust
    pub(super) fn ensure_video_loaded(&mut self, raw_path: &str, base_dir: Option<&Path>) {
        let key = raw_path.trim();
        if key.is_empty() || self.media.video_cache.contains_key(key) {
            return;
        }
        let resolved = self.resolve_video_path(key, base_dir);
        let Ok(loaded) = probe_and_decode_poster(&resolved) else {
            return;
        };
```

where

- `extract_common_publish_doc(&snapshot, ...)` = iterates `0..snapshot.block_count()`, converting every block to Markdown, plain text, and structured `CommonBlock` facets synchronously on the UI thread (verified in [common_doc.rs:30-44](file:///home/alexis/Development/folio/crates/folio-integrations/src/publish/common_doc.rs#L30-L44)). It runs once when opening the Publish dialog (`:1173`) and a second time on submit (`:1265`).
- `fallback_entries` = walks all `B` blocks unconditionally even when `formatted.entries` and `records` are already populated, and `resolve_bibliography_export_inputs` does not flush `ensure_citations_formatted_sync(doc_id)` first.
- `probe_and_decode_poster(&resolved)` = spawns/runs synchronous media container probing and poster frame decoding on the UI thread during scroll (`ensure_visible_images_loaded`), boot, or document open.
- `self.autosave_worker.flush_sync()` = blocks the UI thread until every queued `WriteSnapshot` across all documents finishes serializing `to_markdown()` and calling `fs::write` + rename on disk.

Failure scenario:
1. Opening the Publish dialog on a large manuscript freezes the UI thread while `extract_common_publish_doc` walks all blocks and allocates full Markdown and plain-text copies. Clicking "Publish" freezes the UI thread a second time to repeat the exact same extraction.
2. Exporting a bibliography from the Block Menu walks all 650,000 blocks unconditionally even when `citation_cache` already holds every formatted entry.
3. Saving Document A (`on_document_saved_for_autosave`, `:1051`) or discarding Document A (`discard_document_autosave_sync`, `:1060`) while Document B (14M words) is writing an autosave snapshot blocks the UI thread for the full serialization and disk write duration of Document B.
4. Scrolling past a new video or image on slow disk or network storage blocks the UI thread inside `probe_and_decode_poster` or `image::image_dimensions`.

Proposed minimal fix:
1. In `open_publish_dialog` and `prepare_publish_job`, extract `CommonPublishDoc` in a background `Task::perform` on an `Arc`-cloned `DocumentSnapshot` (and keep the extracted `CommonPublishDoc` + `doc_version` in `PublishDialogState` to reuse on submit when unchanged).
2. In `resolve_bibliography_export_inputs`, call `ensure_citations_formatted_sync(doc_id)` first and execute the `iter_blocks` fallback ONLY when `formatted.entries.is_empty() || records.is_empty()`.
3. Replace global `autosave_worker.flush_sync()` in `on_document_saved_for_autosave` and `discard_document_autosave_sync` with an asynchronous per-`DocId` `AutosaveCommand::Discard { doc_id, path }` queued behind that document's writes (preserving ordering without stalling the UI thread).
4. Dispatch `ensure_image_loaded` and `ensure_video_loaded` misses as background `Task::perform` jobs that deliver decoded metadata/handles via a `Message::MediaLoaded` event (tracking in-flight keys to avoid duplicate loads).

---

#### F11: Right Inspector `view()` runs quadratic `O(E * O)` citation scans and per-frame FST spell suggestions

- Severity: P1
- Files:
  - [inspector_view.rs:379-429](file:///home/alexis/Development/folio/crates/folio-ui/src/app/inspector_view.rs#L379-L429)
  - [inspector_view.rs:688](file:///home/alexis/Development/folio/crates/folio-ui/src/app/inspector_view.rs#L688)

Verbatim code from [inspector_view.rs:379-391](file:///home/alexis/Development/folio/crates/folio-ui/src/app/inspector_view.rs#L379-L391):

```rust
            let mut entries_col = column![].spacing(10);
            for entry in &cite_out.formatted.entries {
                let first_block = cite_out
                    .occurrences
                    .iter()
                    .find(|o| o.items.iter().any(|t| t.key == entry.cite_key))
                    .map_or(0, |o| o.block_idx);
                let occ_count = cite_out
                    .occurrences
                    .iter()
                    .filter(|o| o.items.iter().any(|t| t.key == entry.cite_key))
                    .count();
```

Verbatim code from [inspector_view.rs:688-690](file:///home/alexis/Development/folio/crates/folio-ui/src/app/inspector_view.rs#L688-L690):

```rust
        let suggestions = self.suggest_for_word(&focused.word, 3);
        let has_suggestions = !suggestions.is_empty();
```

where

- `cite_out.formatted.entries` = all formatted bibliography entries (`E` items) with no row cap.
- `cite_out.occurrences` = all inline citation occurrences across the document (`O` items).
- `self.suggest_for_word(&focused.word, 3)` = runs FST Levenshtein automaton search + ranking against the spelling dictionary on every `FolioApp::view()` render.

Failure scenario:
1. A book or thesis with `E = 1,000` distinct citations and `O = 4,000` inline citation occurrences opens the "In Document" Citations drawer. Every `view()` frame (every keystroke, mouse hover, or `MotionFrame`) executes `2 * 1,000 * 4,000 = 8,000,000` occurrence checks on the UI thread AND constructs an unbounded Iced widget tree of 1,000 multi-button rows.
2. Whenever the Spelling drawer is open with a focused misspelling, every single `view()` render (60 to 120 fps during animations, every hover, every unrelated keystroke) recomputes FST Levenshtein edit-distance suggestions for `focused.word` synchronously inside `view()`.

Proposed minimal fix:
1. Compute `first_block: usize` and `occurrence_count: usize` once per `FormattedBibEntry` inside `CitationWorker` while building `CitationDocOutput`, and cap or paginate rendered rows in `view_document_citations_drawer` (matching the paged Library drawer).
2. Store `cached_suggestions: Option<(String, u64, Vec<String>)>` keyed by `(word, dict_epoch)` inside `SpellingUiState`, populated in `focus_spelling_issue` / `reconcile_focused_spell_issue` / dictionary updates instead of `view()`.

---

#### F12: Overlay classification, keyboard focus, and cancel-cleanup gaps

- Severity: P1
- Files:
  - [overlay_state.rs:215-244](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L215-L244) (`UpdatePopover` omitted from both `is_window_modal()` and `is_pane_popup()`)
  - [overlay_state.rs:718-727](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L718-L727) (`open_overlay` leaves `focused_editor_pane` set)
  - [overlay_state.rs:756-786](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L756-L786) (`dismiss_top_overlay` skips `Publish` cancel and `ConfirmConvertToMetadata` selection clear)
  - [document_ops.rs:748](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L748) (`open_path_in_pane` returns `Task::none()` instead of `self.focus_editor()`)
  - [palette_view.rs:171-177](file:///home/alexis/Development/folio/crates/folio-ui/src/app/palette_view.rs#L171-L177) (`handle_block_picker_nav(Cancel)` skips `clear_active_block_selection()`)

Verbatim code from [overlay_state.rs:229-244](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L229-L244):

```rust
    pub(super) fn is_window_modal(&self) -> bool {
        matches!(
            self,
            Self::Settings
                | Self::FileMenu(_)
                | Self::CommandPalette(_)
                | Self::CitationEditor(_)
                | Self::EditEntity(_)
                | Self::SessionTimerPopover
                | Self::KillRingPicker(_)
                | Self::ConfirmConvertToMetadata(_)
                | Self::UnsavedChangesConfirm(_)
                | Self::Publish(_)
                | Self::SubstackWizard(_)
        )
    }
```

Verbatim code from [overlay_state.rs:756-786](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L756-L786):

```rust
    pub(super) fn dismiss_top_overlay(&mut self) -> Task<Message> {
        match std::mem::take(&mut self.overlay) {
            ActiveOverlay::None | ActiveOverlay::Autocomplete(_) => Task::none(),
            ActiveOverlay::BlockMenu(_) => {
                self.clear_active_block_selection();
                self.focus_editor()
            }
            ActiveOverlay::SubstackWizard(_) => {
                self.substack_ui.cancel_detect();
                self.substack_ui.reset_connect_inputs();
                self.focus_editor()
            }
            ...
            | ActiveOverlay::ConfirmConvertToMetadata(_)
            | ActiveOverlay::UnsavedChangesConfirm(_)
            | ActiveOverlay::Publish(_)
            | ActiveOverlay::SelectionLinkEditor { .. } => self.focus_editor(),
        }
    }
```

where

- `ActiveOverlay::UpdatePopover` = missing from both `is_window_modal()` and `is_pane_popup()`, so callers checking `is_window_modal()` (such as `open_or_update_unified_autocomplete`) treat the update popover as non-existent.
- `open_path_in_pane` ([document_ops.rs:748](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L748)) = opens a new file tab and calls `dismiss_all_modals_and_popups()` then returns `Task::none()`, whereas line 678 (switching to an already-open file) returns `self.focus_editor()`.

Failure scenario:
1. A user clicks File -> Open (or Open Recent) to open a document not yet in the workspace. Because `open_path_in_pane` returns `Task::none()` after closing the File menu, keyboard focus stays lost and the user's first keystrokes do not type into the newly opened document until they click the canvas.
2. Opening `Settings`, `FileMenu`, `ContextMenu`, `UpdatePopover`, `SessionTimerPopover`, `UnsavedChangesConfirm`, or `Publish` calls `open_overlay(...)` without clearing `self.input.focused_editor_pane`. The editor canvas keeps rendering a blinking/active caret (`show_caret == true`) behind the open modal or popover.
3. Pressing `Escape` (or clicking the backdrop) while `ActiveOverlay::Publish` is open runs `dismiss_top_overlay()`, which does not call `self.publish_runtime.cancel_active()` (unlike `ClosePublishDialog` at [integrations_ops.rs:808-814](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs#L808-L814)). Pressing `Escape` on `ConfirmConvertToMetadata` or `Ctrl+G` on `BlockMenu` leaves stale `selected_blocks` highlighted on the canvas.

Proposed minimal fix:
1. Add `Self::UpdatePopover` to `is_window_modal()` and assert exhaustiveness by writing `is_pane_popup` + `is_window_modal` via one `enum OverlayScope { None, PanePopup, WindowModal }` match without wildcards (User: closed union so missing a variant fails to compile).
2. In `open_overlay(&mut self, next: ActiveOverlay)`, if `next.blocks_editor_keyboard()`, clear `self.input.focused_editor_pane.store(0, Ordering::Release)`.
3. Route every overlay exit (`open_overlay` replacement, `dismiss_all_modals_and_popups`, `dismiss_top_overlay`, and `Cancel` in `handle_block_picker_nav`) through one `on_overlay_exited(prev: ActiveOverlay)` helper that handles `SubstackWizard`, `BlockMenu`, `ConfirmConvertToMetadata`, and `Publish` consistently.
4. Change line 748 of `document_ops.rs` from `Task::none()` to `self.focus_editor()`.

---

### P2: Medium findings

#### F13: Parallel close-cleanup paths and unbounded session caches leak per-doc and per-pane state

- Severity: P2
- Files:
  - [autosave_ops.rs:1129-1148](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L1129-L1148) (`finish_close_tab`)
  - [document_ops.rs:146-179](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L146-L179) (`prune_orphaned_tab_models`)
  - [update.rs:577-587](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L577-L587) (`Message::TabDropOn`)
  - [citations_ops.rs:659](file:///home/alexis/Development/folio/crates/folio-ui/src/app/citations_ops.rs#L659) (`services.doc_usage_tags`)
  - [app_state.rs:146-167](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs#L146-L167) (`image_cache`, `video_cache`, `image_dimensions`, `favicon_handles`, `favicon_missing`)
- Design source: User (parallel mechanism: `finish_close_tab` duplicates `prune_orphaned_tab_models` and omits steps).

Verbatim code from [update.rs:577-587](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L577-L587):

```rust
            Message::TabDropOn(to_pane, zone) => {
                if let Some(drag) = self.drag.take_tab()
                    && self
                        .workspace
                        .drop_tab(drag.from_pane, drag.from_tab_idx, to_pane, zone)
                {
                    self.on_active_document_changed();
                }
                self.hover.drop = None;
                self.focus_editor()
            }
```

where

- `self.workspace.drop_tab(...)` = can collapse an emptied source pane (`from_pane`) inside [workspace.rs:489-492](file:///home/alexis/Development/folio/crates/folio-ui/src/workspace.rs#L489-L492), removing `from_pane` from the workspace tree without calling `prune_orphaned_tab_models()`.

Failure scenario:
1. Closing the last tab in a pane via `finish_close_tab` skips `screenplay_pagination_worker.forget_doc(doc_id)` and `cpu_doc_cache.retain_panes(...)`, leaking pagination entries and full RGBA CPU pane strips for collapsed panes.
2. Dragging the sole tab out of a pane (`TabDropOn`) collapses the source pane without pruning `cpu_doc_cache` or `video_players`.
3. Neither close path removes the closed document from `self.services.doc_usage_tags` ([mod.rs:854](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs#L854)), `self.media.metadata_editors`, or `self.media.video_players`.
4. `media.image_cache`, `media.video_cache`, `services.image_dimensions`, `citations_ui.favicon_handles`, and `citations_ui.favicon_missing` have no eviction or LRU cap, growing without bound across a multi-document session.

Proposed minimal fix:
1. Delete the duplicated cleanup block in `finish_close_tab` and call `self.prune_orphaned_tab_models()` from `finish_close_tab`, `ClosePane`, `KeepOnlyPane`, and `TabDropOn`.
2. Inside `prune_orphaned_tab_models()`, also remove closed `DocId` entries from `self.documents`, `self.services.doc_usage_tags`, `self.media.metadata_editors`, and `self.media.video_players`.
3. Cap `image_cache`, `video_cache`, and `favicon_handles` with bounded LRU eviction (or drop unreferenced media on document close).

---

#### F14: `MotionClock` cross-tab bleed, `FocusVeil` wake storm, keystroke timer respawn, and double `update()` sync

- Severity: P2
- Files:
  - [motion.rs:643-673](file:///home/alexis/Development/folio/crates/folio-ui/src/motion.rs#L643-L673)
  - [motion.rs:675-707](file:///home/alexis/Development/folio/crates/folio-ui/src/motion.rs#L675-L707)
  - [motion_ops.rs:198-221](file:///home/alexis/Development/folio/crates/folio-ui/src/app/motion_ops.rs#L198-L221)
  - [update.rs:66-78](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L66-L78)
  - Recursive `self.update(...)` sites: [doc_signals.rs:52](file:///home/alexis/Development/folio/crates/folio-ui/src/app/doc_signals.rs#L52), [doc_signals.rs:473](file:///home/alexis/Development/folio/crates/folio-ui/src/app/doc_signals.rs#L473), [document_ops.rs:530](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L530), [document_ops.rs:566](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L566), [entities_inspector.rs:301](file:///home/alexis/Development/folio/crates/folio-ui/src/app/entities_inspector.rs#L301), [palette_view.rs:256](file:///home/alexis/Development/folio/crates/folio-ui/src/app/palette_view.rs#L256).

Verbatim code from [motion.rs:643-673](file:///home/alexis/Development/folio/crates/folio-ui/src/motion.rs#L643-L673):

```rust
    pub fn arm_focus_veil(&mut self) {
        if self.instant_mode {
            return;
        }
        self.focus_veil_armed_epoch = self.focus_veil_armed_epoch.wrapping_add(1).max(1);
    }
    ...
    pub fn focus_veil_needs_pointer_wake(&self) -> bool {
        self.focus_veil.value() < 0.995 || self.focus_veil.target() < 0.995
    }
```

where

- `focus_veil_armed_epoch` = subscription identity key in `FocusVeilDeadlineKey { epoch }` ([motion_ops.rs:205-210](file:///home/alexis/Development/folio/crates/folio-ui/src/app/motion_ops.rs#L205-L210)). Incrementing it on every keystroke tears down and respawns an async `tokio::time::sleep(1100ms)` stream on every character typed, even after the chrome is already fully veiled (`focus_veil.target() <= FOCUS_VEIL_DIM_ALPHA`).
- `focus_veil_needs_pointer_wake()` = stays `true` for the full 140 ms wake animation (`FOCUS_VEIL_WAKE_MS`) even after `self.focus_veil.target()` is already `1.0`, firing `Message::FocusVeilWake` on every mouse-move pixel while waking.

Failure scenario:
1. A user jumps to a search match or spelling issue (triggering `LandingPulse`, `CaretGlide`, `FocusLampFade`, and `ScrollGlide`) and switches tabs within 400 ms. `on_active_document_changed()` does not cancel those animations. Because `LandingPulse`, `CaretGlide`, and `FocusLampFade` match only `pane_id`, the new tab renders a landing flash and dimming fade on the old tab's block index, while `ScrollGlide` continues scrolling the hidden background tab.
2. While typing continuously in Focus mode after the chrome dims, every keystroke spawns a fresh 1,100 ms async timer subscription only to cancel it on the next keystroke.
3. Moving the mouse to wake veiled chrome emits `Message::FocusVeilWake` on every single pointer move for 140 ms (and runs `sync_metadata_abstract_editors()` on each one).
4. Any handler that calls `self.update(Message::...)` re-entrantly executes `sync_metadata_abstract_editors()` and `sync_motion_targets(was_overlay_open)` twice, with the outer call holding a stale `was_overlay_open` snapshot.

Proposed minimal fix:
1. Add `self.motion.cancel_document_transient_motion()` and call it from `on_active_document_changed()`.
2. Change `focus_veil_needs_pointer_wake(&self)` to `self.focus_veil.target() < 0.995` (once waking toward `1.0`, no further pointer wake messages are needed).
3. In `arm_focus_veil(&mut self)`, return early when `self.focus_veil.target() <= FOCUS_VEIL_DIM_ALPHA + 0.005` (already dimming or dimmed, so no new 1,100 ms timer is needed until a wake occurs).
4. Replace internal re-entrant `self.update(...)` calls with `self.dispatch_update(...)` so post-update hooks run exactly once per top-level Iced message.

---

#### F15: `visible_media_for_tab()` fast path always misses for text-only documents

- Severity: P2
- Files:
  - [document_ops.rs:320-360](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L320-L360)

Verbatim code from [document_ops.rs:320-346](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L320-L346):

```rust
    pub(super) fn visible_media_for_tab(
        &self,
        tab: &LiveTabModel,
    ) -> (Vec<VisibleImageRect>, Vec<VisibleVideoRect>) {
        if (tab.last_drawn_scroll_y - tab.scroll_y).abs() < 0.5
            && (!tab.visible_images.is_empty() || !tab.visible_videos.is_empty())
        {
            return (tab.visible_images.to_vec(), tab.visible_videos.to_vec());
        }
        ...
        tab.doc.read(|doc| {
            ...
            let vis = doc.visible_blocks(doc_top, f64::from(vp_h) + 180.0);
            ...
            for idx in vis {
                let Some((key, dims, is_video)) = self.media_dims_for_block(&doc.block(idx).data)
                else {
                    continue;
                };
```

where

- `tab.visible_images` and `tab.visible_videos` = cached media rects recorded by the last canvas draw. Both are empty on text-only documents or text-only viewports.
- `visible_media_for_tab` = called inside `view_pane` ([workspace_view.rs:286](file:///home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs#L286)) for every visible pane on every `FolioApp::view()` render.

Failure scenario:
1. For every text-only document (or any viewport showing only prose), `!tab.visible_images.is_empty() || !tab.visible_videos.is_empty()` is `false`.
2. On every single `view()` frame for every open pane, `visible_media_for_tab` misses the cache, locks `tab.doc`, computes `visible_blocks(...)`, and runs `O(log B)` `doc.block(idx)` lookups for every visible block.

Proposed minimal fix:
1. Short-circuit immediately when `self.media.image_cache.is_empty() && self.media.video_cache.is_empty()` (already guarantees `media_dims_for_block` returns `None` for every block).
2. Add an `O(1)` `media_block_count()` summary on `BlockSumTree` (or store `last_drawn_doc_version` on `LiveTabModel`) so viewports with zero media return `(Vec::new(), Vec::new())` in `O(1)` without locking `tab.doc`.

---

#### F16: Single-owner derived-view and mutation-pipeline drift across six subsystems

- Severity: P2
- Files:
  - `open.headings` built in 3 places: [mod.rs:1291](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs#L1291), [document_ops.rs:608](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L608), [autosave_ops.rs:507](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs#L507)
  - `finalize_search_mutation` diverges from `mark_document_dirty`: [search_ops.rs:778-795](file:///home/alexis/Development/folio/crates/folio-ui/src/app/search_ops.rs#L778-L795) vs [document_ops.rs:1140-1170](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L1140-L1170)
  - `StepMeasure` diverges from `apply_typography_change`: [update.rs:1019-1025](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L1019-L1025) vs [update.rs:852-862](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L852-L862)
  - Discarded favicon `Task<Message>` from `refresh_bookmarks_drawer_cache()`: [update_actions.rs:1006](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L1006), [update_actions.rs:1079](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L1079)
  - Jump paths missing `ensure_visible_images_loaded()` and `recenter_convergence_for_viewport()`: [focus_filter.rs:368-374](file:///home/alexis/Development/folio/crates/folio-ui/src/app/focus_filter.rs#L368-L374), [search_ops.rs:554-565](file:///home/alexis/Development/folio/crates/folio-ui/src/app/search_ops.rs#L554-L565), [update_actions.rs:942-955](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L942-L955)
  - Disabling one publish provider closes the shared Publish modal even when the other provider is enabled: [integrations_ops.rs:742-748](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs#L742-L748), [substack_ops.rs:581-586](file:///home/alexis/Development/folio/crates/folio-ui/src/app/substack_ops.rs#L581-L586)
- Design source: User ("One model for the old and the new" and single-owner derived views from `AGENTS.md` rule 2), Ousterhout (repetition and information leakage).

Verbatim code from [update.rs:1019-1025](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L1019-L1025):

```rust
            Message::StepMeasure(delta) => {
                self.settings.measure_px = (self.settings.measure_px + delta).clamp(440.0, 960.0);
                self.sync_typography_from_settings();
                self.persist_settings();
                self.notify_typography_changed();
                Task::none()
            }
```

Verbatim code from [update_actions.rs:1005-1010](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L1005-L1010):

```rust
                if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                    let _ = self.refresh_bookmarks_drawer_cache();
                }
                self.status_toast = format!("Enriched scholarly metadata for @{cite_key}");
                self.services.citation_worker.notify_library_updated();
                Task::none()
```

where

- `StepMeasure` = duplicates `apply_typography_change()` but omits `ensure_font_preview_fresh()` and `refresh_active_doc_map()`.
- `let _ = self.refresh_bookmarks_drawer_cache()` = silently drops the `Task<Message>` returned to fetch missing favicons for the updated drawer page.
- `finalize_search_mutation` = omits `cancel_spell_fix_all_internal(None)` and `reset_script_only_search_scope_if_prose()` performed by `mark_document_dirty`.

Failure scenario:
1. Running Replace All while a Spell Fix-All job is in flight leaves the stale Fix-All job running against pre-replace byte ranges because `finalize_search_mutation` skipped `cancel_spell_fix_all_internal(None)`.
2. Jumping across a 650k-block document via Focus Filter step, or via Search/Spelling jump with `reduce_motion == true`, lands in an unmeasured region without recentering `HeightConvergenceWorker` or loading newly visible images, leaving stale scrollbar geometry and placeholder image boxes until the user manually nudges the wheel.
3. Adjusting page measure leaves the Settings font preview and document map out of date.
4. Enriching or saving a citation drops favicon fetch tasks for newly surfaced domains in the Library drawer.
5. Disabling ATProto publishing while Substack publishing is active (or vice versa) cancels an active Substack publish job and closes the Publish dialog.

Proposed minimal fix:
1. Build `open.headings` exclusively through one helper (`initial_headings_for_buf` / `refresh_active_outline`).
2. Route `finalize_search_mutation` through `mark_document_dirty` (or a shared `post_document_mutation` helper), route `StepMeasure` through `apply_typography_change()`, and return the `Task<Message>` from `refresh_bookmarks_drawer_cache()`.
3. Create one `jump_active_pane_to_scroll(tab_id, target_y, animated)` flow that always calls `ensure_visible_images_loaded()` and `recenter_convergence_for_viewport()` immediately when non-animated (and at glide completion when animated).
4. Close `ActiveOverlay::Publish` on provider toggle only when `!self.is_any_publish_available()`.

---

#### F17: Eager startup favicon load and UI-thread full `CitationSearchIndex` clones

- Severity: P2
- Files:
  - [citations_ops.rs:195-206](file:///home/alexis/Development/folio/crates/folio-ui/src/app/citations_ops.rs#L195-L206)
  - [citations_ops.rs:314-323](file:///home/alexis/Development/folio/crates/folio-ui/src/app/citations_ops.rs#L314-L323)
  - [update_actions.rs:996-1000](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L996-L1000), [update_actions.rs:1069-1073](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs#L1069-L1073)

Verbatim code from [citations_ops.rs:195-206](file:///home/alexis/Development/folio/crates/folio-ui/src/app/citations_ops.rs#L195-L206):

```rust
    let initial_entries = store.list_all_with_usage().unwrap_or_default();
    let initial_favicons = store.load_all_favicons().unwrap_or_default();
    let words_typed_today = store.words_typed_today().unwrap_or(0);
    ...
    let favicon_handles: HashMap<String, image::Handle> = initial_favicons
        .into_iter()
        .map(|(dom, bytes)| (dom, image::Handle::from_bytes(bytes)))
        .collect();
```

Verbatim code from [citations_ops.rs:314-323](file:///home/alexis/Development/folio/crates/folio-ui/src/app/citations_ops.rs#L314-L323):

```rust
pub(super) fn apply_doc_usage_batches(
    current: &CitationSearchIndex,
    batches: &[(String, HashSet<String>)],
) -> CitationSearchIndex {
    let mut snap = current.clone();
    for (doc_tag, key_set) in batches {
        snap = snap.with_updated_doc_usages(doc_tag, key_set);
    }
    snap
}
```

where

- `store.load_all_favicons()` = reads every cached favicon PNG blob in SQLite synchronously during `FolioApp::boot_with_config` before the first frame paints.
- `apply_doc_usage_batches` = runs inside `self.citations_ui.search_index.rcu(...)` on the UI thread, cloning the entire `CitationSearchIndex` once upfront and once per batch item.

Failure scenario:
1. A researcher syncing Firefox/Chrome bookmarks accumulates 5,000+ domains in SQLite. Startup blocks reading all 5,000 PNG blobs into RAM even if the Library drawer is closed.
2. Each `CitationIndexUpdated` event clones the entire `CitationSearchIndex` multiple times on the UI thread (`snap = snap.with_updated_doc_usages(...)` inside the loop), causing typing hitches whenever citations change.

Proposed minimal fix:
1. Remove `store.load_all_favicons()` from startup. Load favicons lazily from SQLite inside `queue_missing_favicons` only for domains visible in the Library drawer, autocomplete popup, or citation hover card.
2. Apply `DocUsages` and metadata patches on the `store_writer` background thread (which already owns SQLite writes) or mutate `snap` in place once before swapping the `Arc<CitationSearchIndex>` via `ArcSwap::store`.

---

#### F18: `view_base_shell` shifts `center_col`'s Iced widget-tree index when toggling the left sidebar

- Severity: P2
- Files:
  - [titlebar.rs:30-31](file:///home/alexis/Development/folio/crates/folio-ui/src/app/titlebar.rs#L30-L31)
  - [titlebar.rs:154-175](file:///home/alexis/Development/folio/crates/folio-ui/src/app/titlebar.rs#L154-L175)
  - Compare with fixed-slot comment in [workspace_view.rs:179-181](file:///home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs#L179-L181).

Verbatim code from [titlebar.rs:154-174](file:///home/alexis/Development/folio/crates/folio-ui/src/app/titlebar.rs#L154-L174):

```rust
        let mut main_row = row![].height(Length::Fill).width(Length::Fill);

        if show_left {
            main_row = main_row.push(UnclampedPin::clipped_drawer(
                self.view_outline_sidebar(),
                LEFT_SIDEBAR_WIDTH,
                left_w,
                false,
            ));
        }

        main_row = main_row.push(center_col);

        if show_right {
            main_row = main_row.push(UnclampedPin::clipped_drawer(
                self.view_right_inspector(self.settings.right_drawer_tab),
                RIGHT_SIDEBAR_WIDTH,
                right_w,
                true,
            ));
        }
```

where

- `show_left` = `left_w > 0.5`. When `show_left` flips from `false` to `true` (or `true` to `false`), `center_col` shifts between child index `0` and child index `1` of `main_row`.

Failure scenario:
1. Iced reconciles widget state (including `DocumentWidget` focus, IME state, hover state, and `scrollable` offsets inside `center_col`) by child index.
2. Toggling the left sidebar shifts `center_col` from index 0 to index 1, causing Iced to recreate widget state across the entire workspace column (including any open metadata `text_editor` or inline input inside `center_col`). Both `titlebar.rs:30-31` and `workspace_view.rs:179-181` explicitly document fixed-slot mounting elsewhere to prevent this exact Iced state loss, but `main_row` omits it.

Proposed minimal fix:
Always push three children into `main_row`: `left_slot` (`UnclampedPin::clipped_drawer(...)` when `show_left`, else `space::horizontal().width(0)`), `center_col`, and `right_slot` (`UnclampedPin::clipped_drawer(...)` when `show_right`, else `space::horizontal().width(0)`).

---

#### F19: Fourteen `app/` files exceed 1,070 lines, with four files 9 to 93 lines from the 1,500-line build gate

- Severity: P2
- Files:
  - [crates/folio-ui/src/app/mod.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/mod.rs): 1,491 / 1,500 lines (9 lines left)
  - [crates/folio-ui/src/app/integrations_ops.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/integrations_ops.rs): 1,462 / 1,500 lines (38 lines left)
  - [crates/folio-ui/src/app/update_actions.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs): 1,457 / 1,500 lines (43 lines left)
  - [crates/folio-ui/src/app/autosave_ops.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/autosave_ops.rs): 1,407 / 1,500 lines (93 lines left)
  - Also above 1,070 lines: `margin_comments.rs` (1,372), `overlays.rs` (1,367), `update.rs` (1,322), `test_helpers.rs` (1,274), `document_ops.rs` (1,260), `metadata_ops.rs` (1,235), `titlebar.rs` (1,142), `entities_inspector.rs` (1,117), `workspace_view.rs` (1,082), `update_ops.rs` (1,071).
- Design source: Ousterhout (change amplification and cognitive load), Muratori (human-time cost when every fix triggers an emergency split).

Failure scenario:
1. `crates/folio-ui/build.rs` hard-fails compilation when any file under `crates/*/src/` crosses 1,500 lines. Adding 10 lines to `app/mod.rs` (for example, one new `Message` variant or invariant fix) or 40 lines to `integrations_ops.rs` / `update_actions.rs` / `autosave_ops.rs` (such as F01 or F02) immediately breaks the build.
2. In `app/mod.rs`, lines 46 to 163 (118 lines) are pure `pub use` re-exports of widget IDs, lines 486 to 757 (272 lines) are a flat 190+-variant `Message` enum, and lines 890 to 1,491 mix boot wiring, subscriptions, and render-service lifecycle.

Proposed minimal fix:
Split the four highest-pressure files along knowledge boundaries before landing the F01 through F12 fixes:
- `app/mod.rs` -> extract `app/messages.rs` (the `Message` enum and action enums) and `app/boot.rs` (`FolioBootConfig`, `boot_with_config`, `subscription`).
- `app/integrations_ops.rs` -> extract `app/publish_ops.rs` (publish dialog, `extract_common_publish_doc`, job execution) from ATProto auth/session management.
- `app/update_actions.rs` -> split into `app/spell_ops.rs` (spell fix-all, suggestions, personal dictionary) and `app/block_edit_ops.rs` (block menu, drag reorder, insert/convert).
- `app/autosave_ops.rs` -> split into `app/close_confirm_ops.rs` (close tab/pane/quit confirmation and `PendingCloseAction`) and `app/autosave_ops.rs` (recovery, debounce flush, sidecar persistence).

---

#### F20: `FolioApp` god-object state leakage and shallow pass-through boilerplate in `overlay_state.rs`

- Severity: P2
- Files:
  - [app_state.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs)
  - [overlay_state.rs:1-787](file:///home/alexis/Development/folio/crates/folio-ui/src/app/overlay_state.rs#L1-L787)
  - [update.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs)
  - [update_actions.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update_actions.rs)
- Design source: Ousterhout (information leakage, temporal decomposition, shallow pass-through methods), Muratori (cost multiplied by callers), User (missing ownership boundaries for multi-stock invariants).

Concrete evidence:
1. Over 30 files under `crates/folio-ui/src/app/` open `impl FolioApp` and directly read and write `self.workspace`, `self.tab_models`, `self.documents`, `self.media`, `self.overlay`, and `self.services`. There is no type boundary enforcing the bijection between `workspace`, `tab_models`, and `documents`, nor enforcing that `focused_pane` changes notify `DocumentIndexHub`.
2. That exposed knowledge directly caused five distinct runtime defects in this audit: F01 (`documents` never pruned), F02 (`ClosePane` bypassing unsaved confirm), F09 (10 focus sites skipping `on_active_document_changed`), F13 (parallel cleanup paths diverging), and F16 (derived-view owners bypassed).
3. `overlay_state.rs` (787 lines) defines a 20-variant `ActiveOverlay` enum followed by ~50 shallow `is_*`, `as_*`, `as_*_mut`, `take_*`, and `close_*` pass-through methods (lines 125 to 390) plus split cleanup logic across `open_overlay`, `dismiss_all_modals_and_popups`, `dismiss_top_overlay`, `ClosePublishDialog`, `CancelConvertToMetadata`, and `handle_block_picker_nav`. Adding one new overlay variant (`UpdatePopover`) required remembering to update 5 separate functions, and missed `is_window_modal()` (F12).

Likely change and co-changing sites:
- Likely change: adding a new per-document derived store (such as a comments index or export cache) or a new modal dialog.
- Sites that must change together today: `mod.rs` (`FolioApp` fields), `autosave_ops.rs` (`finish_close_tab`), `document_ops.rs` (`prune_orphaned_tab_models`, `on_active_document_changed`), `update.rs` (`TabDropOn`), `overlay_state.rs` (5 match blocks), `widgets.rs` (`ShortcutContext` / `classify_key_press`), and `test_helpers.rs` (`check_internal_invariants`).

Cost assessment:
- Human-time cost (Muratori): High. Every new panel, modal, or per-document store creates silent drift across 6 to 10 files that compiles cleanly until a user or PBT trace hits the exact split-pane or close sequence.
- Run-speed cost (Muratori): Neutral on its own (zero runtime cost to enforce ownership through Rust visibility and `DocumentRegistry` methods).

Proposed minimal fix:
1. Introduce a `DocumentStore` (or `WorkspaceDocuments`) struct owning `(workspace, tab_models, documents)` privately, exposing semantic flows (`open_tab`, `focus_pane`, `close_tab`, `close_pane`, `keep_only_pane`, `drop_tab`) that return a typed `WorkspaceTransition { closed_docs: Vec<DocId>, closed_panes: Vec<PaneId>, active_doc_changed: bool }`. Callers handle side effects once from `WorkspaceTransition` and cannot break bijection or skip focus sync.
2. Replace `ActiveOverlay`'s `is_pane_popup` / `is_window_modal` / `blocks_editor_keyboard` booleans with one exhaustive `fn descriptor(&self) -> OverlayDescriptor` returning `{ scope, blocks_editor_keyboard, blocks_global_shortcuts, clears_editor_focus }`, and delete unused `is_*`/`as_*` pass-through methods in favor of direct `matches!` / `if let` expressions.

---

### P3: Low findings

#### F21: Legacy `O(all words)` minimap code in `match_review.rs` has zero production callers

- Severity: P3
- Files:
  - [match_review.rs:49-289](file:///home/alexis/Development/folio/crates/folio-ui/src/match_review.rs#L49-L289)
  - [match_review.rs:330-390](file:///home/alexis/Development/folio/crates/folio-ui/src/match_review.rs#L330-L390)
- Design source: User (parallel mechanism beside `doc_map`), Muratori (dead machinery with maintenance cost).

Concrete evidence:
- Production code in `app/` ([inspector_view.rs:841](file:///home/alexis/Development/folio/crates/folio-ui/src/app/inspector_view.rs#L841) and [search_view.rs:210](file:///home/alexis/Development/folio/crates/folio-ui/src/app/search_view.rs#L210)) calls only `view_match_review_panel` ([match_review.rs:404](file:///home/alexis/Development/folio/crates/folio-ui/src/match_review.rs#L404)) and uses `MatchAnchor`, `MatchMinimapWord`, and `MatchReviewColors`.
- `build_match_minimap_from_doc` (which walks `0..doc.block_count()` and tokenizes every word in the document), `build_match_minimap_from_spell`, `compute_match_minimap_layout`, `DocumentMatchMinimap`, and the `SpellingMinimap` adapter (`spell_minimap.rs`) have zero production callers in `app/`. They are only referenced by legacy unit tests (`tests/search_replace.rs:433`) and `lib.rs` re-exports.

Proposed minimal fix:
Migrate the remaining test assertions in `tests/search_replace.rs` to `UnifiedDocumentMap`, then remove `build_match_minimap_from_doc`, `build_match_minimap_from_spell`, `compute_match_minimap_layout`, `DocumentMatchMinimap`, and `spell_minimap.rs` (~350 lines of dead `O(all words)` code).

---

#### F22: Per-frame Unicode fuzzy ranking and unfiltered block-picker keyboard navigation

- Severity: P3
- Files:
  - [unicode_picker_ops.rs:277-281](file:///home/alexis/Development/folio/crates/folio-ui/src/app/unicode_picker_ops.rs#L277-L281)
  - [palette_view.rs:190-220](file:///home/alexis/Development/folio/crates/folio-ui/src/app/palette_view.rs#L190-L220)

Verbatim code from [unicode_picker_ops.rs:277-281](file:///home/alexis/Development/folio/crates/folio-ui/src/app/unicode_picker_ops.rs#L277-L281):

```rust
        let matches = rank_unicode_entries(
            &picker.query,
            picker.category,
            UNICODE_PICKER_MAX_RESULTS,
        );
```

Verbatim code from [palette_view.rs:194-215](file:///home/alexis/Development/folio/crates/folio-ui/src/app/palette_view.rs#L194-L215):

```rust
                let count = crate::block_picker::rank_block_types(
                    folio_core::BlockType::insertable_all(),
                    &picker.query,
                    &self.settings.block_type_usage,
                    now,
                )
                .len();
                ...
                let count = crate::block_picker::rank_block_types(
                    folio_core::BlockType::convertible_all(),
                    &menu.query,
                    &self.settings.block_type_usage,
                    now,
                )
                .len();
```

where

- `rank_unicode_entries` = runs `nucleo_matcher::Matcher` fuzzy matching over `UNICODE_CATALOG` on every `view()` frame while the Unicode picker is open (including pointer moves and cursor blinks).
- `BlockType::insertable_all()` / `BlockType::convertible_all()` = unfiltered lists that include `DocumentMetadata` even when the active document already has a singleton `DocumentMetadata` block (whereas `view` and `submit` use `insertable_block_types_for_pane` / `convertible_block_types_for_pane`).

Failure scenario:
1. Pressing Down in Insert Picker or Block Menu while searching `"meta"` on a document that already contains a `DocumentMetadata` block advances `selected` against a larger `count` than the rendered/submitted list, causing off-by-one selection or dead arrow-key steps.
2. Keeping the Unicode picker open with a non-empty query re-runs fuzzy matching on every frame.

Proposed minimal fix:
1. Cache `cached_matches: Vec<UnicodeMatch>` inside `UnicodePickerState`, recomputed only on open, `QueryChanged`, and `CategorySelected`.
2. In `handle_block_picker_nav`, compute candidate counts using `insertable_block_types_for_pane(picker.pane_id)` and `convertible_block_types_for_pane(menu.pane_id)`.

---

#### F23: Avoidable hot-path allocations in `sync_motion_targets` and `infer_document_title`

- Severity: P3
- Files:
  - [motion_ops.rs:180-187](file:///home/alexis/Development/folio/crates/folio-ui/src/app/motion_ops.rs#L180-L187)
  - [metadata_ops.rs:134-155](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L134-L155)

Verbatim code from [motion_ops.rs:180-187](file:///home/alexis/Development/folio/crates/folio-ui/src/app/motion_ops.rs#L180-L187):

```rust
        let live_panes: Vec<u64> = self
            .workspace
            .pane_ids()
            .into_iter()
            .map(|p| p.0)
            .collect();
        self.motion
            .sync_pane_focus(self.workspace.focused_pane.0, &live_panes);
```

Verbatim code from [metadata_ops.rs:134-152](file:///home/alexis/Development/folio/crates/folio-ui/src/app/metadata_ops.rs#L134-L152):

```rust
fn infer_document_title(doc: &DocumentBuffer, path: Option<&Path>) -> String {
    let mut first_any_heading: Option<String> = None;
    for (idx, _id, level) in doc.collect_heading_locs() {
        ...
            if level == 1 {
                return trimmed;
            }
```

where

- `self.workspace.pane_ids()` = allocates a `Vec<PaneId>`, then `.map().collect()` allocates a second `Vec<u64>` on every non-motion `FolioApp::update` call (every keystroke, hover, scroll, and worker event).
- `doc.collect_heading_locs()` = allocates a `Vec<(usize, u64, u8)>` of all `H` headings across the document (`O(H log B)`) even though `infer_document_title` stops at the first non-empty H1 heading.

Proposed minimal fix:
1. Short-circuit `sync_pane_focus` in `MotionClock` when `self.workspace.is_single_pane()` (the common case) or fill a small stack buffer / iterate without allocating two `Vec`s.
2. Add an early-exit heading visitor on `BlockSumTree` (or stop after scanning the first N headings) for `infer_document_title`.

---

## Suggested `tk create` tickets

High-impact tickets ordered by priority and dependency:

1. `Prune closed documents from FolioApp::documents and unify tab/pane close cleanup` (F01, F13, F20: removes closed `DocId`s, fixes AppImage closed-file resurrection, unifies `finish_close_tab` / `prune_orphaned_tab_models` / `TabDropOn`, adds `documents` bijection assertion to `check_internal_invariants`)
2. `Gate ClosePane, KeepOnlyPane, and AppImage restart with unsaved-changes confirmation and forced autosave flush` (F02)
3. `Key video playback sessions by (TabId, BlockId) to stop stuck 30 fps timers and cross-tab frame bleed` (F03)
4. `Move FocusFilter turn stepping and bar counts off the UI thread and out of view()` (F04)
5. `Move Edit Entity prose-mention lookup and rename planning off the UI thread and cache inspector occurrence rows` (F05)
6. `Block global shortcuts behind open modals and stop intercepting Ctrl+H in Emacs mode` (F06)
7. `Stop running sync_metadata_abstract_editors on every update and key cache by block generation` (F07)
8. `Skip refresh_active_doc_map when left sidebar is closed and cache spelling DocumentMapMatches by revision` (F08)
9. `Encapsulate WorkspaceLayout::focused_pane behind focus_pane_and_sync to eliminate split-pane desyncs` (F09)
10. `Move publish extraction, media probing, and autosave discard off the UI thread and guard bibliography export fallback` (F10)
11. `Eliminate O(E * O) citation scans and per-frame FST spell suggestions in Right Inspector view()` (F11)
12. `Make ActiveOverlay classification exhaustive, clear editor focus on modal open, and unify overlay exit cleanup` (F12, F20)
13. `Cancel transient MotionClock animations on tab switch, stop FocusVeil pointer wake storm and keystroke timer respawn` (F14, F23)
14. `Fix text-only fast path in visible_media_for_tab and stabilize fixed 3-slot main_row in view_base_shell` (F15, F18)
15. `Split app/mod.rs, integrations_ops.rs, update_actions.rs, and autosave_ops.rs below the 1,500-line gate` (F19)
16. `Unify single-owner derived views (headings, search mutation, measure step, jump recentering) and lazy-load citation favicons` (F16, F17)
