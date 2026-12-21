# Folio engineering and testing guide

Folio is a native WYSIWYG Markdown focus writer in Rust using Iced 0.14 for application chrome and a direct `wgpu` `Primitive` canvas for the document surface. Read `docs/plans/2026-12-08-folio-architecture.md` for the performance budgets and crate boundaries.

## Project management with GitHub

Track all Folio issues, features, bugs, and refactors on GitHub (`alexispurslane/folio`) through the `gh` CLI instead of local `.tickets/` files.

- Label bugs with `bug`.
- Label features with `story`.
- Track large features and refactors as parent issues labeled `epic` with GitHub sub-issues for the constituent tasks.
- List every issue that a commit resolves in the commit message pushed to `main` (for example `Fixes #12`).
- When an issue is complete, close it with `gh issue close <number> --comment "..."` and explain in the comment what was changed and how it resolves the issue.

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

Folio follows the `test-driven-development` skill (including `model-first-tdd.md`) for the RED and GREEN cycle, `test-hardening` for post-green coverage and mutation testing, and `proptest-praxis` for broad bug-discovery campaigns. Because Folio is a durable stateful application with persistent trees, caches, and background workers, it operates at Level 3 of the cumulative testing ladder (BDD unit tests and shrunk regressions, plus PBT and differential recalculation oracles, plus state classification, RIPR audits, and naive reference model updates in RED before writing production code).

The sections below are Folio-specific supplements to those skills and match the high-assurance section of `README.md`.

### Folio verification map

| Tier | Sub-layer | Role in Folio | Mutation testing | Primary tools and files |
|---|---|---|---|---|
| Tier 1 | Core unit tests, contracts, and widget unit tests | Domain contracts, edge cases, `check_invariants()`, and focused Iced control checks | Required (`cargo-mutants` + targeted mutants) | `cargo test` in `folio-core`, `folio-typo`, `folio-cite`, `folio-spell`, `folio-ui` pure modules, and focused `iced_test::Simulator` tests |
| Tier 2 | Layer 1: State model checker and differential oracles | Proves `FolioApp` matches one unified naive `ReferenceUiModel` (`App State = Ideal Model`) and recomputation oracles | Required (`cargo-mutants` + targeted state/cache/identity mutants) | `crates/folio-ui/tests/ui_stateful_pbt/` (`actions.rs`, `model.rs`, `search_model.rs`, `executor.rs`, `executor_interactive.rs`, `oracles.rs`) and `ui_state_regressions.rs` |
| Tier 2 | Layer 2: Live UI widget-tree simulator | Drives unmodified `FolioApp::view()` with real clicks, drags, typing, and dismissal (`Rendered UI = App State`) | Required (`cargo-mutants` + targeted UI/view mutants) | `crates/folio-ui/tests/ui_stateful_pbt/layer2.rs` (`iced_test::Simulator` on `tiny-skia` at `1280x800`) |
| Tier 3 | Qualitative visual and UX QA | Catches typography, layout, border, contrast, and usability issues that state checks cannot judge | Not applicable | 1 or 2 `gemini-4-hydrogen` (`medium`) subagents under headless Sway using only mouse, keyboard, and screenshots |

### Folio RED-stage supplements (Tier 1 and Tier 2)

Apply the state classification and RIPR audit from `model-first-tdd.md` to Folio's concrete modules during RED, before writing production code:

| State category | Folio examples | Folio files to update in RED |
|---|---|---|
| Durable state | Open documents (`Vec<ModelBlock>`), `BlockAnnotations` (flags and comment chains), singleton `DocumentMetadata`, undo/redo, disk files, pane tree, tabs, focused pane, `settings.json`, search query/mode/`SearchIgnoreSet`, citation library, spelling dictionaries | Add minimal state to `ReferenceUiModel` (`model.rs`, `search_model.rs`), add real entry points (including multi-block selections and drags, not just single-block helpers) to `UiAction` (`actions.rs`, `executor.rs`, `executor_interactive.rs`), and add `ViewInteraction` coverage in `layer2.rs` for new UI controls. |
| Ephemeral UI state | Modals and popovers (Settings, File menu and submenus, Block Menu, Command Palette, citation editor, kill-ring picker, citation autocomplete), focus, cursor, selection, Emacs pending prefix, kill-ring chain, drag flags, search `preview_override` | Keep out of `ReferenceUiModel`. Add stateless safety invariants in `oracles.rs` (modal exclusivity, submenu hygiene, focus-vs-popup rules, valid `[@` autocomplete triggers), single-step checks in `executor.rs`, and focused tests in `ui_state_regressions.rs` and `layer2.rs`. |
| Derived caches and workers | `SharedBlockCache`, glyph and image caches, Outline headings, search match spans, spelling issues, formatted citations | Keep out of `ReferenceUiModel`. Add differential recomputation checks in `oracles.rs` comparing cached or worker output against a fresh uncached recomputation on identical input. |

Additional Folio-specific Tier 1 and Tier 2 rules:

1. **Identity continuity oracle:** Maintain `ModelBlock::uid` in `ReferenceUiModel` and verify the per-document `uid -> BlockId` bijection in `oracles.rs` (`block_id_oracle`) across single-block and multi-block moves, in-place transforms, shortcuts, and undo/redo.
2. **Contracts:** Keep `check_invariants()` on core structures and `check_internal_invariants()` on `FolioApp` updated for tree structure, workspace-tab to `tab_models` bijection, and cache invariants.
3. **Headless Iced widget testing:** Add focused `iced_test::Simulator` tests (`ICED_TEST_BACKEND=tiny-skia`) for new controls and popovers confirming widgets render, expected labels appear, and clicks emit the right `Message`. Give interactive dropdown triggers, Settings navigation buttons, pane containers (`"workspace-root"`, `"workspace-pane-{id}"`), and Right Inspector tabs stable semantic `Id` values so Layer 2 locates them reliably via `iced_test::selector::id(...)` without colliding on duplicate labels across stacked overlays.
4. **Regression extraction:** Reduce any Tier 2 shrunk counterexample to a minimal deterministic test in `crates/folio-ui/tests/ui_state_regressions.rs` and commit the fix with that test.
5. **Fast defaults vs stress runs:** Keep default PBT case counts fast for `cargo test --workspace` and the Nix sandbox (`64` Layer 1 traces, `24` Layer 2 traces). Use `FOLIO_PBT_L1_CASES` and `FOLIO_PBT_L2_CASES` (for example `512` and `128`) for deep stress runs.

### Folio mutation testing and mandatory reporting

Follow `test-hardening` for mutation testing across Tier 1, Tier 2 Layer 1, and Tier 2 Layer 2 (never Tier 3):

- **Fast, OOM-safe runner setup:** Use `cargo mutate` (zero-dep workspace runner in `xtask/`, wired through `.cargo/config.toml`) instead of hand-rolling `cargo mutants` flags. `.cargo/mutants.toml` sets `profile = "mutants"` (release optimization with `lto = "off"`, `codegen-units = 16`, `debug = 0`, also used by Nix `checkPhase` and all `cargo pbt` presets), `test_tool = "nextest"` (fail-fast), `copy_target = false`, and `cap_lints = true`. `cargo mutate` runs a fast `--list --json` pre-flight, infers `-p` and sets `--test-workspace=false`, automatically picks `--in-place` when `<= 25` mutants match or bounded `-j max(1, min(nproc/2, ceil(M/25)))` plus `--jobserver-tasks max(1, nproc/2)` plus `CARGO_INCREMENTAL=0` (with host `build.rustc-wrapper` / `sccache`) when `> 25` mutants match, excludes 50k/200k-block and soak torture tests by default (`--include-slow` restores them), sets `FOLIO_PBT_SHRINK_ITERS=0`, wraps runs in `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` plus `nice -n 15` on Linux, and writes outputs to `target/mutants-out/<key>` (`--iterate` skips previously caught mutants). Use `cargo pbt` for zero-maintenance PBT discovery and execution (`--stateless`, `--stateful`, `--layer1`, `--layer2`, `--quick`, `--stress`, `--soak`, `--minutes N`).
- **Targeted semantic fault calibration:** Supplement `cargo-mutants` with targeted semantic faults whenever syntactic mutants cannot represent a real failure mode (skipping cache invalidation, minting a fresh `BlockId` during a reorder, dropping dirty dots or Outline headings in Layer 2, miswiring a modal close handler, or leaking stale active-tab state).
- **Mandatory reporting after test or model changes:** After every change to the testing setup, Tier 1 contracts, or Tier 2 Layer 1 and Layer 2 models or checks, include both of these items in your reply to the user:
  1. Exact mutation results proving the updated tests detect broken logic: each `cargo-mutants` summary and each targeted semantic mutant tested, its outcome (killed or equivalent), and confirmation of zero unexplained survivors.
  2. Concise verbatim code snippets showing the exact changes made to Layer 1 and Layer 2 models and checks (elisions marked with `...` only), each followed by a `where` list defining every variable and function.

### Tier 3: Qualitative visual and UX QA subagents

Run headless Sway QA strictly after Tier 1 and Tier 2 (including mutation verification) are green.

- Launch 1 or at most 2 `gemini-4-hydrogen` (`medium`) subagents when a change affects layout, typography, icons, borders, colors, popovers, shaders, or Wayland CSD behavior. Skip Sway QA for pure logic, worker, or backend changes that do not alter pixels.
- Operate Folio only through real mouse and keyboard input under headless Sway and inspect screenshots like a demanding human user. Do not spend Sway QA re-verifying state-machine logic, persistence, or cache coherency that Tiers 1 and 2 already prove.
- Fail the QA run on visual or UX defects:
  - Text clipping, missing or uneven borders, misaligned hairlines, cramped padding, overlapping widgets, or broken focus rings.
  - Poor contrast or illegible states across Paper Light, Warm Sepia, and Dark Ink themes.
  - Visual inconsistency, such as mismatched icon weights, duplicate icons for the same action, button spam where a native dropdown or checkbox belongs, or inconsistent row shapes across related popups.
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

Run property-based test suites across the workspace (auto-discovers all `proptest!` targets, compiles only matching PBT binaries, and wraps in `systemd-run` 16G cap plus `nice -n 15` plus `sccache`):

```bash
nix develop --command bash -c 'cargo pbt'                                   # quick pass across all stateless and stateful PBTs
nix develop --command bash -c 'cargo pbt --stateless'                       # core/domain PBTs only (does not build folio-ui)
nix develop --command bash -c 'cargo pbt --stress'                          # mutants-profile stress pass (cases=256, L1=512, L2=128)
nix develop --command bash -c 'cargo pbt --layer1 --filter screenplay --l1-cases 512'
nix develop --command bash -c 'cargo pbt --soak --minutes 15'               # continuous mutants-profile soak
```

Run bounded, hardware-scaled mutation testing (auto-selects `--in-place` for `<= 25` mutants or bounded `-j` plus `sccache` for `> 25`, enforces `--test-workspace=false`, skips 50k/200k-block torture tests, and saves outputs under `target/mutants-out/<key>`):

```bash
nix develop --command bash -c 'cargo mutate -f crates/folio-ui/src/workspace.rs --test ui_stateful_pbt'
nix develop --command bash -c 'cargo mutate --diff HEAD~1 --iterate'
nix develop --command bash -c 'cargo mutate -f crates/folio-core/src/script_index.rs --test script_index --dry-run'
```

Build the Nix package and platform release artifacts (on `aleph`, Nix dispatches `aarch64-linux` to `nix-rosetta` and `aarch64-darwin` to `Alexiss-Mac-Studio` automatically):

```bash
nix build .#folio                    # standard Nix package for the host system
nix build .#appimage                 # Linux AppImage (x86_64-linux or aarch64-linux)
nix build .#macos-app                # unpacked macOS Folio.app bundle (aarch64-darwin)
nix build .#release                  # platform release file (AppImage on Linux, .app.zip on macOS)
```

Run full Nix package tests and release artifact builds in parallel across all three local/remote builders (`x86_64-linux` on `aleph`, `aarch64-linux` on `nix-rosetta`, `aarch64-darwin` on `Alexiss-Mac-Studio`) and post per-target GitHub commit statuses (`nix / <system>`), or publish a full cross-platform GitHub Release directly:

```bash
nix run .#check                         # builds x86_64-linux, aarch64-linux, aarch64-darwin in parallel and posts commit statuses
nix run .#check-linux                   # builds x86_64-linux and aarch64-linux only and posts commit statuses
nix run .#check-macos                   # builds aarch64-darwin only and posts commit status
nix run .#release -- v0.2.0             # builds and tests all 3 platforms in parallel first, then tags HEAD, pushes, publishes GitHub Release + SHA256SUMS.txt, and posts statuses
nix run .#release-tag -- v0.2.0         # builds and publishes all 3 platforms for an existing tag (supports --notes-file)
```

When adding or changing crates in `Cargo.toml` or `Cargo.lock`:

1. Run `git add` on any new files so the git Nix flake sees them.
2. Update `cargoHash` in `flake.nix`.
3. Verify `x86_64-linux`, `aarch64-linux`, and `aarch64-darwin` Nix builds pass (`nix build .#packages.x86_64-linux.release`, `nix build .#packages.aarch64-linux.release`, and `nix build .#packages.aarch64-darwin.release`), which builds `folio` (running the full workspace test suite including `ui_stateful_pbt` inside Nix) and packs all three release artifacts.
