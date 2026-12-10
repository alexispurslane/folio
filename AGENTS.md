# Folio engineering and testing guide

Folio is a native WYSIWYG Markdown focus writer in Rust using Iced 0.14 for application chrome and a direct `wgpu` `Primitive` canvas for the document surface. Read `docs/plans/2026-12-08-folio-architecture.md` for the performance budgets and crate boundaries.

## Architecture and separation of concerns

Keep business logic strictly separate from Iced view and widget code.

- Domain logic lives in `folio-core` (document buffer, Markdown and math parsing, Emacs/CUA commands, bibliography reconciliation), `folio-typo` (font loading, Knuth-Plass line breaking, hyphenation, math layout, glyph atlas, background height convergence), `folio-cite` (Firefox/Zen bookmark sync, SQLite citation store, CSL formatting, exporters), and `folio-spell` (FST spellcheck dictionary, tokenization, background spell worker, n-gram predictions).
- Pure UI state and layout logic inside `folio-ui` lives in standalone modules (`workspace.rs`, `settings.rs`, `render_list.rs`, `spell_minimap.rs`, `font_preview.rs`) that compile and test without launching a window.
- `FolioApp` (`crates/folio-ui/src/app.rs`) follows the Elm architecture (`State`, `Message`, `update`, `view`). Keep `FolioBootConfig` and `FolioApp::boot_with_config` working so tests can boot `FolioApp` headlessly on CPU with shared read-only fonts and dictionaries and a temporary `settings.json` file.
- Put any UI-level state transition that keeps multiple stores in step behind one single-owner method (such as `on_active_document_changed` and `mark_document_dirty`), and route all document mutations through `SharedDocument::edit` so `DocumentIndexHub` broadcasts automatically to every subscribed background worker.
- Core data structures and `FolioApp` expose `check_invariants(&self)` and `check_internal_invariants(&self)` to verify tree structure, bijection between workspace tabs and `tab_models`, and cache invariants on demand.
- Background workers (`SpellWorker`, `SearchWorker`, `CitationWorker`, `HeightConvergenceWorker`) must track pending work with monotonic sequence counters (`submitted_seq` and `completed_seq`, plus `EvalCancelToken`), never an `AtomicBool` flag that can race with channel sends.

## Scaling and concurrency architecture

Folio targets manuscripts up to 14,000,000 words and 650,000+ blocks with sub-millisecond typing and zero idle CPU. Every new feature and refactor must follow these rules:

1. Keep the UI thread in `O(viewport)`. Every UI event handler (keystroke, scroll, font change, focus change, or tick) must touch only the active block or a bounded window around the visible screen (the viewport), never all `B` blocks in the document.
2. Give each derived view one owner. Route every update of a derived view (such as `open.headings` via `refresh_active_outline`) through one owner method that enforces its scaling cap. Never let a second subsystem rebuild the same derived state directly and bypass the cap.
3. Separate causes from storage through `SharedDocument`, `DocumentIndexHub`, and persistent `TreeWriteback`. `DocumentBuffer` stays a pure value structure with no citation metadata and no worker handles. `SharedDocument` wraps the buffer lock and broadcasts one `DocumentEvent` to every registered `DocIndexSubscriber` (`SpellWorker`, `SearchWorker`, `CitationWorker`, `HeightConvergenceWorker`) after every content mutation (`origin != EditOrigin::DerivedLayout`) and active-document switch. Workers read immutable `DocumentSnapshot`s (`O(1)` `Arc` root clones), cancel stale work with `EvalCancelToken`, and return structural or layout updates as persistent `TreeWriteback` values built off-thread via path-copying (`BlockSumTree::with_batch_heights` or `build_bibliography_writeback`). On commit (`DocumentBuffer::apply_tree_writeback`, drained up to `16` batches per `ConvergenceTick`), an unchanged ABA-safe `TreeRootPin` (`Arc::ptr_eq`) installs the new root in `O(1)` (~5 ns). If the user edited concurrently, `apply_tree_writeback` rebases `TreePatch` onto the live tree (`composed_delta_since` index shift plus `block.generation` check for heights, idempotent `reconcile_bibliography` for bibliography). `DerivedLayout` writebacks do not bump `version` or broadcast, and `DerivedBibliography` writebacks reach a zero-work fixed point in `CitationWorker`.
4. Use one model for whole-document per-block operations, with block-local incremental patching for edits. Every operation that must evaluate all `B` blocks runs on `folio_core::BlockEvalPool::global()` (`M` persistent worker threads sized from `std::thread::available_parallelism()`) into a lock-free `folio_core::BlockEvalCache<Epoch, V>` (`papaya::HashMap` inside an `ArcSwap` epoch container).
   - On cold loads, tab switches, epoch changes, or bulk structural edits, partition `B` blocks evenly into `M` contiguous slices of `N = ceil(B / M)` blocks per thread (after an optional `< 1 ms` Phase 1 viewport warm for immediate visual feedback).
   - Evaluate each block directly into the lock-free cache keyed by `(block.generation, epoch)` with automatic capacity growth so large files never clear the cache mid-sweep.
   - On small edits (`DocumentSnapshot::composed_delta_since` up to `256` dirty blocks), evaluate only the dirty slice into `BlockEvalCache` and splice it directly into the sorted worker output (`doc_issues`, `matches` and `block_runs`, or `CitationDocOutput`), shifting tail block indices by `block_shift()`, instead of walking all `B` blocks.
   - Never spawn per-wave OS threads with `thread::scope` or introduce a new `RwLock<HashMap>` per-block cache when `BlockEvalPool` and `BlockEvalCache` fit.
   - Keep `Block` and `BlockSumTree` free of feature-specific parsed metadata (no `Block::citations` or `citations_version`). Store sparse per-block feature data in its owning worker's lock-free cache (such as `SharedCitationCache`), using an `AtomicBool` fast path when empty and `block.data.contains_citation_start()` only while frame 1 is in flight.
5. Pay per-block cost for actual size and avoid inner-loop allocations. Store small blocks compactly in `BlockText` (`Arc<str>` up to `2,048` bytes, promoting to `ropey::Rope` only for giant blocks), iterate block ranges sequentially with `iter_blocks` instead of repeated `O(log B)` `block(idx)` lookups, and keep per-word and per-line inner loops allocation-free.
6. Classify every new feature before implementing:
   - Viewport-visible features (outline rows, lazy images, visible shaping, viewport-outward height convergence) stay capped to a viewport window and re-center on scroll.
   - Whole-document per-block features (spellcheck, regex search, citations, bulk load, bulk export) run off the UI thread as `DocIndexSubscriber` workers on `BlockEvalPool::global()` with `BlockEvalCache`, using `composed_delta_since` for block-local edits.
   - Synchronous save or export flows that require derived worker state call the owning worker's explicit flush barrier (such as `CitationWorker::flush_sync`) instead of duplicating extraction logic on the UI thread.

## Three-tier testing protocol

Every feature and bug fix uses three complementary verification tiers, with Tier 2 split into two headless model-checking sub-layers. This protocol matches the high-assurance section of `README.md`.

| Tier | Sub-layer | Goal | Mutation testing | Primary tools and files |
|---|---|---|---|---|
| Tier 1 | Core unit tests and contracts | Prove features implement their intended happy-path behavior, edge cases, and data-structure invariants | Required (`cargo-mutants` + targeted mutants when needed) | `cargo test` in domain crates, `folio-ui` pure modules, `check_invariants()`, and focused `iced_test::Simulator` tests |
| Tier 2 | Layer 1: Application state model checker and differential cache oracle | Prove Folio's complex, heavily cached application state matches a simple, uncached reference model across randomized internal state events | Required (`cargo-mutants` + targeted state/cache mutants) | `crates/folio-ui/tests/ui_stateful_pbt/` (`proptest` + `ReferenceUiModel` + `oracles.rs`) and `ui_state_regressions.rs` |
| Tier 2 | Layer 2: Live UI widget-tree and layout simulator | Prove the real rendered UI matches application state across clicks, drags, typing, and dismissal, establishing `UI = App State = Ideal Model` transitively | Required (`cargo-mutants` + targeted UI/view mutants) | `crates/folio-ui/tests/ui_stateful_pbt/layer2.rs` (`iced_test::Simulator` on `tiny-skia`) |
| Tier 3 | Qualitative visual and UX QA | Catch aesthetic, typographic, layout, contrast, and usability issues that state and functional checks cannot judge | Not applicable | 1 or 2 `gemini-4-hydrogen` (`medium`) subagents under headless Sway using only mouse, keyboard, and screenshots |

### Tier 1: Red-green TDD, contracts, and mutation testing

1. Before implementing a feature or bug fix, write failing unit tests that define the core desired happy-path behavior and important edge cases in domain language.
2. Run the tests and confirm they fail for the right reason (missing behavior, not a typo or missing import).
3. Implement the smallest clean change that makes the tests pass, then refactor while green.
4. Keep `check_invariants()` and `check_internal_invariants()` updated for core data structures, business logic, and multi-store internal orchestration.
5. For new Iced controls or popovers, add focused `iced_test::Simulator` tests (`ICED_TEST_BACKEND=tiny-skia`) confirming widgets render, expected labels appear, and clicks emit the right `Message`.
6. Run `cargo-mutants` (and targeted semantic mutants when automated syntactic mutations do not cover a logic choice) to prove Tier 1 tests detect changes to the feature's logic instead of passing vacuously.

### Tier 2: Transitive two-layer headless model checking

`crates/folio-ui/tests/ui_stateful_pbt/` runs headlessly on CPU without Wayland, Sway, or Vulkan (`ICED_TEST_BACKEND=tiny-skia`) and proves end-to-end equivalence transitively: Layer 1 checks `App State = Ideal Model`, and Layer 2 checks `UI = App State`.

- Layer 1 (`actions.rs`, `model.rs`, `search_model.rs`, `executor.rs`, `executor_interactive.rs`, `oracles.rs`) builds directly on Folio's Elm architecture (`State`, `Message`, `update`, `view`). `FolioApp` routes state changes through explicit `Message` values and commands. Layer 1 maps those transitions onto `UiAction` variants and runs the same randomized traces on both `FolioApp` and one unified `ReferenceUiModel`. After each step, Layer 1 checks `check_internal_invariants()`, stateless UI invariants, persistence across cold relaunches, and differential recomputation oracles.
- Layer 2 (`layer2.rs`) drives the unmodified `FolioApp::view()` through `iced_test::Simulator` at `1280x800` using real clicks, drags, text entry, backdrop clicks, submenu switches, and `Escape` presses. After interactions, Layer 2 asserts that rendered UI state matches `FolioApp` state: laid-out pixel bounds of `"workspace-root"` and every `"workspace-pane-{id}"` against normalized `PaneRect` ratios, active tab titles, dirty indicators, bottom status HUD metrics, Outline headings, modal/panel presence, and `opaque(...)` backdrop isolation.

#### Designing the Layer 1 naive model: durable vs. ephemeral state

Keep one unified `ReferenceUiModel` across all application subsystems instead of separate per-feature models. Cross-subsystem bugs live at the bridges between features, and a siloed model cannot reach them:

- `SearchIgnoreSet` spans shifting across block edits and block moves.
- `ReplaceAll` mutating a document shared across split panes.
- Search replacements triggering bibliography writebacks.
- Panel, search, and document state surviving cold relaunches.

Inside that unified model, store only the minimal internal state needed to make the `UiAction` transitions meaningful. Model durable state, and keep ephemeral UI state out of `ReferenceUiModel`.

| Category | Definition | Analogy | Folio examples | Where it is verified |
|---|---|---|---|---|
| Durable state | State that lives across the application's lifecycle and changes gradually over time through user work. It is the data the application manages. | Global store state (such as Redux) | Open documents (`Vec<ModelBlock>`), undo/redo histories, dirty flags, files on disk, workspace pane tree, open tabs and active tab per pane, focused pane ID, persisted settings (`settings.json`), search query, replacement template, search mode, `SearchIgnoreSet`, citation library, personal spelling dictionary, and session-ignored spelling words | Authoritative fields in `ReferenceUiModel` (`model.rs`, `search_model.rs`) |
| Ephemeral UI state | Short-lived interaction microstate that the UI clears or resets frequently. It stays simple and tracks transient widget interaction. | Local component state (such as React `useState`) | Open or closed chrome modals and popovers (settings dialog, file menu, file submenu, citation editor, kill-ring picker, citation autocomplete popup), editor focus, cursor position, selection mark, Emacs pending prefix (`C-x`, `M-`), kill-ring and `yank_pop` chain state, drag-in-progress flags, and one-shot editable search `preview_override` text | Stateless invariants in `oracles.rs`, per-action transition checks in `executor.rs` and `executor_interactive.rs`, focused unit tests in `ui_state_regressions.rs`, and Layer 2 simulator tests |
| Derived caches and worker outputs | Recomputable secondary views and background worker snapshots built from durable state. | Memoized selectors or query caches | Shaped lines, glyph and image caches, outline headings, search match spans, spelling issues, and formatted citations | Stateless differential recomputation oracles in `oracles.rs` |

Mirroring ephemeral UI state inside `ReferenceUiModel` creates a shadow copy of `FolioApp`'s dismissal logic. That mirror breaks during UI refactors. It also masks real bugs, such as modal stacking or stale popups, whenever the mirror copies a missing dismissal.

Keep ephemeral UI actions in `UiAction` so random traces still exercise them alongside durable edits. Check their contracts with single-step assertions in `executor.rs` and `executor_interactive.rs`, plus stateless invariants in `oracles.rs`:

- At most one modal is open at once.
- The file submenu is `None` when the file menu is closed.
- Citation autocomplete is closed when a modal is open or no editor pane has focus.
- Every open citation autocomplete sits on a valid `[@` trigger at the active cursor.
- No Emacs pending prefix remains after a completed action, and `preview_override` is empty when a regex error is active.

Follow these rules whenever you change Folio:

1. When you add a feature, command, shortcut, setting, or workflow that changes durable state, add its `UiAction` variants to Layer 1. Update `ReferenceUiModel` with the minimal state those transitions need, and add `ViewInteraction` coverage in Layer 2 if it has UI controls.
2. When you add ephemeral UI state (a modal, popover, submenu, focus rule, selection behavior, or transient input override), do not mirror it in `ReferenceUiModel`. Drive it through `UiAction` and `ViewInteraction`, check its rules with stateless invariants in `oracles.rs` or per-action checks in `executor.rs`, and lock down its behavior with unit tests in `crates/folio-ui/tests/ui_state_regressions.rs`.
3. When you add a cache or background worker (such as block shaping, glyph or image caches, spellcheck, search matches, headings, or formatted citations), add a differential recomputation oracle in `oracles.rs`. Compare the cached or worker output against a fresh uncached recomputation on identical input.
4. When Tier 2 catches a bug, reduce the shrunk counterexample to a minimal deterministic regression test in `crates/folio-ui/tests/ui_state_regressions.rs` and commit the fix with that regression test.
5. In Iced 0.14, `Radio` widgets do not publish text through `Widget::operate()`, and duplicate labels across stacked overlays match in widget-tree order. Give interactive radio wrappers, Settings navigation buttons, pane containers, and Right Inspector tabs stable semantic `Id` values so Layer 2 can locate and click them reliably via `iced_test::selector::id(...)`.
6. Keep default PBT case counts fast for `cargo test --workspace` and the Nix sandbox (`64` Layer 1 traces, `24` Layer 2 traces). Use `FOLIO_PBT_L1_CASES` and `FOLIO_PBT_L2_CASES` (for example `512` and `128`) for deep stress runs.

### Mutation testing across Tiers 1 and 2

Run mutation testing at every verification layer except Tier 3 (qualitative visual QA):

- Use `cargo-mutants` as the default automated mutation engine for Tier 1 unit logic, Tier 2 Layer 1 state/layout/buffer logic, and Tier 2 Layer 2 UI/view helpers.
- Supplement `cargo-mutants` with targeted semantic fault injections whenever syntactic mutants cannot represent a real failure mode (for example: skipping cache invalidation in Layer 1, dropping dirty dots or Outline headings in Layer 2, miswiring a modal close handler, or leaking stale active-tab state).
- Every viable mutant must be killed by its layer's tests, or explicitly recorded as equivalent. If a viable mutant survives, strengthen the model, check, or unit test until it dies.
- Keep mutation runs polite and OOM-safe on shared hardware: wrap the single `nice -n 15` `cargo mutants --in-place` process in `systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0` with `--timeout 15`, `CARGO_BUILD_JOBS=$(( $(nproc) / 2 ))`, and a narrow test target (`-- --test ui_stateful_pbt`). That isolates any infinite-allocation mutant to its own cgroup so it cannot exhaust host RAM. Do not pass `--copy-target=true` (it strips execute permissions from `aws-lc-rs`'s `build-script-build`), and never spawn unbounded parallel Cargo processes.

### Mandatory reporting after test or model changes

After every change to the testing setup, Tier 1 contracts, or Tier 2 Layer 1 and Layer 2 models or checks, your reply to the user MUST include both of these items:

1. Mutation verification results proving the updated tests actually detect broken logic. List each `cargo-mutants` summary and each targeted semantic mutant tested, its outcome (killed or equivalent), and confirm zero unexplained survivors.
2. Shortened, concise code examples showing the exact changes made to the Layer 1 and Layer 2 models and checks (real code snippets with `...` elisions only, each followed by a `where` list defining every variable and function).

### Tier 3: Qualitative visual and UX QA subagents

Use headless Sway QA strictly as the final qualitative check after Tier 1 and Tier 2 (including mutation verification) are green. Mutation testing does not apply to Tier 3.

- Launch 1 or at most 2 `gemini-4-hydrogen` (`medium`) subagents when a change affects layout, typography, icons, borders, colors, popovers, shaders, or Wayland CSD behavior. Skip Sway QA for pure logic, worker, or backend changes that do not alter pixels.
- Have each subagent operate Folio only through real mouse and keyboard input under headless Sway and inspect screenshots like a demanding human user.
- Do not spend Sway QA runs re-verifying state-machine logic, keyboard command sequences, persistence, or cache coherency that Tier 1 and Tier 2 already prove.
- Instruct each Sway QA subagent to act as a strict visual and UX critic and fail the run on defects such as:
  - Text clipping, missing or uneven borders, misaligned hairlines, cramped padding, overlapping widgets, or broken focus rings.
  - Poor contrast or illegible states across Paper Light, Warm Sepia, and Dark Ink themes.
  - Visual inconsistency, such as mismatched icon weights, duplicate icons for the same action, button spam where a native dropdown, radio button, or checkbox belongs, or inconsistent row shapes across related popups.
  - Visual noise and lack of restraint, such as extra badges, borders, or helper text where quiet whitespace and clear hierarchy belong.

## Compile-time code quality gates

Every crate inherits `[workspace.lints]` from `Cargo.toml`, so `rustc` warnings and all enabled Clippy lints fail compilation automatically during `cargo check`, `cargo build`, `cargo test`, and `cargo clippy`. Do not silence these gates with `#[allow(...)]`. Refactor the underlying module, function, or struct instead.

- Compiler and Clippy errors (`Cargo.toml` and `clippy.toml`): `warnings = "deny"`, `clippy::all = "deny"`, `cognitive-complexity-threshold = 25`, `too-many-lines-threshold = 150`, `too-many-arguments-threshold = 5`, `excessive-nesting-threshold = 5`, `max-struct-bools = 3`, `max-fn-params-bools = 3`, `type-complexity-threshold = 250`, `enum-variant-size-threshold = 200`, `large_futures = "deny"`, and `large_stack_arrays = "deny"`.
- File length and copy-paste duplication (`crates/folio-ui/build.rs`): runs automatically during `cargo clippy`, `cargo check`, `cargo build`, and `cargo test` with zero external scripts or Node.js tools. The build script rejects any production `.rs` file in `crates/*/src/` over `1,500` lines and any duplicated production token sequence of `80` or more tokens spanning at least `6` lines.
- Module layout: keep `crates/folio-core/src/document/`, `crates/folio-core/src/markdown/`, `crates/folio-ui/src/render_list/`, `crates/folio-ui/src/doc_widget/`, and `crates/folio-ui/src/app/` split cleanly by knowledge boundary.

## Build, test, and Nix commands

Run all Cargo and test commands inside the Nix dev shell:

```bash
nix develop --command bash -c 'FOLIO_DICT_DIR=/tmp/folio-dict-test cargo test --workspace --no-fail-fast'
nix develop --command bash -c 'cargo clippy --workspace --all-targets'
```

Run a deep UI PBT stress pass in release mode:

```bash
nix develop --command bash -c 'FOLIO_DICT_DIR=/tmp/folio-dict-test FOLIO_PBT_L1_CASES=512 FOLIO_PBT_L2_CASES=128 cargo test --release -p folio-ui --test ui_stateful_pbt -- --nocapture'
```

Run bounded mutation testing on Layer 1 or Layer 2 targets (on a clean committed tree):

```bash
systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0 -- \
  nix develop --command bash -c 'FOLIO_DICT_DIR=/tmp/folio-dict-test CARGO_BUILD_JOBS=$(( $(nproc) / 2 )) nice -n 15 cargo mutants --in-place --timeout 15 -f crates/folio-ui/src/workspace.rs -- --test ui_stateful_pbt'
```

Build the Nix package and platform release artifacts (on `aleph`, Nix dispatches `aarch64-linux` to `nix-rosetta` and `aarch64-darwin` to `Alexiss-Mac-Studio` automatically):

```bash
nix build .#folio                    # standard Nix package for the host system
nix build .#appimage                 # Linux AppImage (x86_64-linux or aarch64-linux)
nix build .#macos-app                # unpacked macOS Folio.app bundle (aarch64-darwin)
nix build .#release                  # platform release file (AppImage on Linux, .app.zip on macOS)
```

Run macOS tests via the remote `aarch64-darwin` builder and post the `macos / aarch64-darwin` GitHub commit status, or publish a full cross-platform release:

```bash
nix run .#check-macos                # builds packages.aarch64-darwin.release and posts GitHub commit status
nix run .#release -- v0.1.1          # tags, pushes for Linux CI, builds macOS in parallel, uploads zip and SHA256SUMS.txt
nix run .#release-macos -- v0.1.1    # builds and uploads the macOS zip for an existing tag
```

When adding or changing crates in `Cargo.toml` or `Cargo.lock`:

1. Run `git add` on any new files so the git Nix flake sees them.
2. Update `cargoHash` in `flake.nix`.
3. Verify `x86_64-linux`, `aarch64-linux`, and `aarch64-darwin` Nix builds pass (`nix build .#packages.x86_64-linux.release`, `nix build .#packages.aarch64-linux.release`, and `nix build .#packages.aarch64-darwin.release`), which builds `folio` (running the full workspace test suite including `ui_stateful_pbt` inside Nix) and packs all three release artifacts.
