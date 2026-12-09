# Folio engineering and testing guide

Folio is a native WYSIWYG Markdown focus writer in Rust using Iced 0.14 for application chrome and a direct `wgpu` `Primitive` canvas for the document surface. Read `docs/plans/2026-12-08-folio-architecture.md` for the performance budgets and crate boundaries.

## Architecture and separation of concerns

Keep business logic strictly separate from Iced view and widget code.

- Domain logic lives in `folio-core` (document buffer, Markdown and math parsing, Emacs/CUA commands, bibliography reconciliation), `folio-typo` (font loading, Knuth-Plass line breaking, hyphenation, math layout, glyph atlas, background height convergence), `folio-cite` (Firefox/Zen bookmark sync, SQLite citation store, CSL formatting, exporters), and `folio-spell` (FST spellcheck dictionary, tokenization, background spell worker, n-gram predictions).
- Pure UI state and layout logic inside `folio-ui` lives in standalone modules (`workspace.rs`, `settings.rs`, `render_list.rs`, `spell_minimap.rs`, `font_preview.rs`) that compile and test without launching a window.
- `FolioApp` (`crates/folio-ui/src/app.rs`) follows the Elm architecture (`State`, `Message`, `update`, `view`). Keep `FolioBootConfig` and `FolioApp::boot_with_config` working so tests can boot `FolioApp` headlessly on CPU with shared read-only fonts and dictionaries and a temporary `settings.json` file.
- Put any state transition that keeps multiple stocks in step behind one single-owner method (such as `on_active_document_changed` and `mark_document_dirty`) so no caller can forget to refresh the Outline, inline citation labels, or background spellcheck.
- Core data structures and `FolioApp` expose `check_invariants(&self)` / `check_internal_invariants(&self)` to verify tree structure, bijection between workspace tabs and `tab_models`, and cache invariants on demand.
- Background workers (`SpellWorker`, `HeightConvergenceWorker`) must track pending work with monotonic sequence counters (`submitted_seq` and `completed_seq`), never an `AtomicBool` flag that can race with channel sends.

## Three-tier testing strategy

Every feature and bug fix uses three complementary test layers. Each layer has a distinct job so functional logic gets fast, exhaustive coverage on CPU and Sway QA focuses strictly on visual craft.

| Tier | Job | Primary tools and files | When to run |
|---|---|---|---|
| Tier 1: Red-green TDD unit tests | Prove business logic and isolated UI elements work on the core proposed behavior and edge cases | `cargo test` in domain crates, `folio-ui` pure modules, and targeted `iced_test::Simulator` unit tests | First, before writing implementation code |
| Tier 2: Multi-layer headless stateful PBT | Stress-test features in combination, verify invariants across relaunches, and check caches and hit-testing without Sway or GPU | `crates/folio-ui/tests/ui_stateful_pbt.rs` (`proptest` + `ReferenceUiModel` + `iced_test::Simulator` on `tiny-skia`) and `ui_state_regressions.rs` | On every feature, bug fix, cache change, and `cargo test --workspace` |
| Tier 3: Visual Sway QA subagents | Final visual and aesthetic defense for typography, spacing, borders, contrast, themes, shaders, and Wayland CSD | 1 or 2 `gemini-4-hydrogen` (`medium`) subagents under headless Sway | Last, only after Tier 1 and Tier 2 are green and visual UI changed |

### Tier 1: Red-green TDD with unit tests

1. Write failing unit tests for the separated business logic before writing implementation code.
2. Run the tests and confirm they fail for the right reason (missing behavior, not a compile typo).
3. Implement the smallest clean change that passes the tests, then refactor while green.
4. For new Iced UI elements or popovers, add focused `iced_test::Simulator` unit tests (with `ICED_TEST_BACKEND=tiny-skia`) to confirm the happy path: widgets render, expected labels appear, and clicks emit the right `Message`.
5. Keep Tier 1 tests focused on the core behavior that the feature proposes, plus edge cases and contracts. Do not duplicate combinatorial fuzzing here.

### Tier 2: Multi-layer headless stateful PBT

`crates/folio-ui/tests/ui_stateful_pbt.rs` has two headless CPU layers that run without Wayland, Sway, or Vulkan:

- Layer 1 (Elm state, block buffer, nested layout, persistence, and cache model checker) uses `proptest` swarm profiles to generate action sequences (`UiAction`), executes each step on both `FolioApp` and the independent `ReferenceUiModel` (tracking each document's plain `Vec<ModelBlock>` text, lossless undo/redo, derived stats, and recursive binary `ModelLayout` `[0, 1]^2` pane rectangles with zero readback from `FolioApp`), verifies `check_internal_invariants()`, checks `settings.json` and `.folio` persistence across cold relaunches, and runs differential cache checks.
- Layer 2 (Iced widget-tree, hit-test, and laid-out pane geometry simulator PBT) drives the unmodified `FolioApp::view()` through `iced_test::Simulator` at 1280x800 on `tiny-skia` to check real widget clicks, `opaque(...)` inner-padding backdrop isolation, submenu switches, asymmetric nested multi-pane drag-and-drop splits, Settings controls, `Escape` dismissal, and laid-out pixel bounds of `"workspace-root"` and every `"workspace-pane-{id}"` against normalized `PaneRect` ratios.

Follow these rules whenever you change Folio:

1. Whenever you add a feature, command, keyboard shortcut, setting, sidebar, modal, or interaction, add the corresponding action(s) to `UiAction` (Layer 1) and/or `ViewInteraction` (Layer 2) and update `ReferenceUiModel`. This verifies that the new feature stays correct in combination with every existing feature under randomized stress, not only on the happy path from Tier 1.
2. Whenever you add a new cache or background worker (such as block shaping, glyph or image caches, spellcheck, headings, or formatted citations), add a differential cache oracle in Layer 1 that compares the cached or worker-published result against a fresh uncached recomputation on identical input.
3. Whenever PBT catches a bug, reduce the shrunk counterexample to a minimal deterministic regression test in `crates/folio-ui/tests/ui_state_regressions.rs` and commit the fix together with that regression test.
4. In Iced 0.14, `Radio` widgets do not publish text through `Widget::operate()`, and duplicate labels across stacked overlays match in widget-tree order. Give interactive radio wrappers, Settings navigation buttons, and Right Inspector tabs stable semantic `Id` values so Layer 2 can click them reliably via `iced_test::selector::id(...)`.
5. Keep default PBT case counts fast for local `cargo test --workspace` and the Nix sandbox (`64` Layer 1 traces, `24` Layer 2 traces). Use `FOLIO_PBT_L1_CASES` and `FOLIO_PBT_L2_CASES` (for example `512` and `128`) for deep stress runs.

### Tier 3: Visual Sway QA subagents

Use headless Sway QA strictly as the final visual defense after Tier 1 and Tier 2 pass.

- Launch 1 or at most 2 `gemini-4-hydrogen` (`medium`) subagents when a change affects layout, typography, icons, borders, colors, popovers, shaders, or Wayland CSD behavior. Skip Sway QA for pure logic, worker, or backend changes that do not alter pixels.
- Do not spend Sway QA runs re-verifying state-machine logic, keyboard command sequences, persistence, or cache coherency that Tier 1 and Tier 2 already cover.
- Instruct each Sway QA subagent to be a strict, picky visual design critic. They must inspect every screenshot and fail the run on visual defects:
  - Text clipping, missing or uneven borders, misaligned hairlines, cramped padding, overlapping widgets, or broken focus rings.
  - Poor contrast or illegible states across Paper Light, Warm Sepia, and Dark Ink themes.
  - Visual inconsistency, such as mismatched icon weights, duplicate icons for the same action, button spam where a native dropdown, radio button, or checkbox belongs, or inconsistent row shapes across related popups.
  - Visual noise and lack of restraint, such as throwing extra details, badges, borders, or helper text onto the screen where quiet whitespace and clear hierarchy belong.

## Build, test, and Nix commands

Run all Cargo and test commands inside the Nix dev shell:

```bash
nix develop --command bash -c 'FOLIO_DICT_DIR=/tmp/folio-dict-test cargo test --workspace --no-fail-fast'
nix develop --command bash -c 'cargo clippy --workspace --all-targets -- -D warnings'
```

Run a deep UI PBT stress pass in release mode:

```bash
nix develop --command bash -c 'FOLIO_DICT_DIR=/tmp/folio-dict-test FOLIO_PBT_L1_CASES=512 FOLIO_PBT_L2_CASES=128 cargo test --release -p folio-ui --test ui_stateful_pbt -- --nocapture'
```

When adding or changing crates in `Cargo.toml` or `Cargo.lock`:

1. Run `git add` on any new files so the git Nix flake sees them.
2. Update `cargoHash` in `flake.nix`.
3. Verify both `x86_64-linux` and `aarch64-linux` Nix builds pass (`nix build .#packages.x86_64-linux.folio` and `nix build .#packages.aarch64-linux.folio`), which also runs the full workspace test suite including `ui_stateful_pbt` inside the Nix sandbox.
