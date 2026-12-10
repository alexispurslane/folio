# Folio

[![CI](https://github.com/alexispurslane/folio/actions/workflows/ci.yml/badge.svg)](https://github.com/alexispurslane/folio/actions/workflows/ci.yml)
[![Release](https://github.com/alexispurslane/folio/actions/workflows/release.yml/badge.svg)](https://github.com/alexispurslane/folio/actions/workflows/release.yml)
[![License: 0BSD](https://img.shields.io/badge/license-0BSD-blue.svg)](LICENSE)

Folio is a native Markdown focus writer in Rust for long-form essays and academic manuscripts. It combines print-grade typography, automatic citation formatting, Firefox Sync research archiving, block-based editing with split panes, and fast offline academic spellcheck in one GPU-rendered desktop app.

![Folio writing workspace with Outline sidebar, GPU typeset prose, display LaTeX equation, and Citations inspector](docs/screenshots/hero.png)

## Key features

### Typography

Folio formats each paragraph as a whole rather than breaking lines one word at a time. Whole-paragraph justification (using the Knuth-Plass algorithm) pairs with automatic English hyphenation so lines keep even spacing without wide gaps, while hanging punctuation nudges commas, periods, and quotes slightly into the margins so the edges of the column look straight to the eye.

- Bundled typefaces: iA Writer Quattro, iA Writer Duospace, iA Writer Mono, STIX Two Text, STIX Two Math, and Inter for UI chrome, all ready out of the box with no font setup.
- Built-in mathematics: write inline equations like `$E = mc^2$` or centered display equations in LaTeX, laid out with proper baselines, fractions, roots, integrals, and scripts directly on the GPU.
- Live typography settings: switch between Paper Light, Warm Sepia, and Dark Ink themes, tune font size, line height, and column width, pick justified or ragged-right text, toggle ligatures, hyphenation, and hanging punctuation, and preview every change live before closing Settings.
- Crisp text rendering: quarter-pixel horizontal glyph placement, stem darkening, gamma-correct blending, and selectable grayscale or RGB subpixel rendering keep small prose sharp on both standard and HiDPI displays.

![Folio Settings Typography page in Dark Ink theme showing STIX Two Text live font preview and typography controls](docs/screenshots/typography.png)

### Citation management

Type `[@` anywhere in your prose to search your citation library instantly, or paste a web URL or DOI straight after `[@` to save and cite a new source on the spot. Folio keeps inline citations, footnotes, and your bibliography synchronized automatically as you write.

- Automatic academic styles: formats manuscripts in MLA (9th ed.), Chicago Author-Date (18th ed.), and Chicago Notes & Bibliography (18th ed.), with a choice of inline citations plus a Works Cited / References section or superscript footnotes.
- Per-document overrides: set global defaults for new manuscripts in Settings, and override the style or placement for any individual document in the Citations panel without affecting your other open files.
- Background metadata lookup: fetches article titles, authors, dates, journal details, and Crossref DOI records automatically in the background when you cite a link.
- Portable exports: export finished manuscripts and bibliographies to clean Markdown, BibTeX (`.bib`), CSL-JSON (`.json`), YAML (`.yaml`), or a self-contained HTML page (`.html`).

![Floating citation autocomplete popup over STIX Two Text prose with managed Works Cited bibliography and Citations inspector](docs/screenshots/citations.png)

### Firefox Sync integration

Folio turns your Firefox and Zen Browser bookmarks and reading history into a searchable citation library, keeping a permanent local copy so older references remain citable even after your browser clears expired history.

- Automatic local browser indexing: watches local Firefox and Zen Browser profiles and reads safe temporary snapshots without ever locking the browser, caching site icons for quick visual scanning.
- Optional Firefox Sync sign-in: sign in to your Mozilla account directly from Folio to pull bookmarks and browsing history across devices. Sync data is decrypted locally on your machine with end-to-end encryption, and saved credentials stay restricted to your user account.
- Full archive control: filter your Library panel by All, History, or Bookmarks, see which manuscripts cite each source, and permanently forget individual URLs or entire domains whenever you choose.

![Settings Firefox Sync panel in Warm Sepia over the synced citation Library drawer](docs/screenshots/firefox-sync.png)

### Block-based editing

Every paragraph, heading, bullet item, numbered item, quote, code block, display equation, image, table, and divider is an independent block. Raw Markdown syntax appears only inside the formatting span where your cursor sits, keeping the rest of the page clean and readable.

- Direct block controls: drag any block by its left handle to reorder it, click the handle to convert, duplicate, or delete one or many Shift-selected blocks at once, or click the inline `+` bar to insert a new block anywhere. Smart `Enter` and `Backspace` split, continue, or downgrade lists, headings, quotes, and code blocks cleanly.
- Nested split-pane tiling: drag any tab onto a pane's top, bottom, left, right, or center drop zone to create arbitrary nested splits or merge tabs across panes, or control splits from the keyboard.
- Hybrid CUA and Emacs keymaps: defaults to familiar CUA shortcuts (copy, paste, undo, redo) paired with Emacs line motion (`Ctrl+a`, `Ctrl+e`, `Ctrl+f`, `Ctrl+b`, `Ctrl+k`), plus a full Emacs preset with kill ring, fuzzy yank search, incremental search, and lossless branching undo that never discards earlier edit history.
- Academic and philosophy spellcheck: ships with an 886,841-word offline dictionary that recognizes specialized scholarly and philosophical vocabulary (`Heidegger`, `Merleau-Ponty`, `Dasein`, `hylomorphism`, `différance`) while skipping code, math, URLs, and citations. Typos receive crisp red wavy underlines, right-click suggestions, one-key `Tab` completion and autocorrect hints, and red markers on a zoomed-out document minimap.

![Two-pane split workspace showing typed Markdown blocks, Outline sidebar, spelling underlines, and Spelling minimap](docs/screenshots/block-editing.png)

### Performance

Folio keeps interactive editing in `O(viewport)` and `O(log B)` so a multi-million-word manuscript feels as responsive as a short novella. Text edits inside a block scale logarithmically with block length (`O(log N)`), and structural edits across the document (inserting, deleting, splitting, or reordering blocks) scale logarithmically with block count (`O(log B)`). Only the blocks visible on screen shape during typing or scrolling. Height measurement, spellcheck, regex search, citation indexing, and browser sync all run off the UI thread over immutable snapshots so typing never stalls.

To set a concrete worst-case floor, the profiler runs against a 14,000,000-word torture manuscript (`97.1 MB`, `649,476` blocks, `108,246` headings, and `36,082` images, display LaTeX equations, code blocks, and tables) alongside a homologous `35,000`-word novella (`1,620` blocks, `90` images) using the bundled `886,834`-word binary FST dictionary (`4.9 MB` on disk). Each chart plots geometric means and log-normal Student-t `95%` prediction intervals (`n = 10` for whole-document passes, `n = 50` for edits, jumps, and `1`-block patches, and `n = 360` for continuous uncached scroll frames). Across that `400×` increase in size, every UI-thread upper `95%` prediction bound stays more than `12×` below the `120 FPS` (`8.3 ms`) frame budget: typing (`0.20 ms`, `95% PI [0.14, 0.28] ms`), opening the virtualized Document Map (`0.03 ms`, `95% PI [0.02, 0.03] ms`), cold jumps (`0.32 ms`, `95% PI [0.16, 0.65] ms`), and continuous scrolling into fresh uncached blocks (`0 / 360` dropped frames, `95% PI <= 0.39 ms`, `0.61 ms` max). Whole-document work runs off the UI thread (`67.8 ms` regex search, `57.6 ms` Replace All across `36,082` hits, `116.2 ms` full spellcheck), while editing a single block runs incremental `1`-block patches (`0.10` to `0.19 ms`) instead of rescanning the document.

![Folio performance and asymptotic scaling from a 35K-word novella to a 14M-word, 649K-block, 36K-image torture test](docs/screenshots/performance-scaling.png)

![Folio displaying a 205,590-word manuscript across 24 chapters with live Outline navigation and bottom metrics HUD](docs/screenshots/performance.png)

### High-assurance development

Folio uses three complementary layers of verification (documented in [AGENTS.md](AGENTS.md)) so every feature is checked from core logic up to human-perceived visual craft.

![Three-tier verification architecture and captured stateful PBT and mutation testing telemetry](docs/screenshots/high-assurance.png)

1. Tier 1 (red-green TDD, contracts, and mutation testing): red-green TDD tests (128 across five crates) lock in each feature's intended happy-path behavior and edge cases before implementation, while internal contracts verify core data-structure invariants after every operation. Mutation testing (`cargo-mutants` plus targeted semantic mutants when needed) alters production logic on purpose to prove tests actually catch behavior drift.
2. Tier 2 (transitive two-layer model checking and mutation testing): Layer 1 drives thousands of randomized internal state actions against both Folio's complex, heavily cached application state and a simple, uncached reference model of idealized behavior, proving they never diverge across caches, tabs, nested splits, text and block edits, undo/redo, and cold relaunches. Layer 2 drives real clicks, drags, and typing against the live widget tree, proving rendered UI state (pane pixel bounds, tab labels, dirty indicators, status-bar metrics, Outline headings, and modal backdrop isolation) matches the application state. Together, they prove transitively that end-to-end UI behavior matches the idealized model for any sequence of user actions, and mutation testing across both layers (`17/17` viable `cargo-mutants` caught on split-pane geometry and `13/13` viable semantic fault injections killed across Layer 1 and Layer 2 with `0` survivors) proves each layer catches broken state or UI logic.
3. Tier 3 (headless visual and UX QA critics): autonomous `gemini-4-hydrogen` subagents operate Folio headlessly under Wayland using only mouse and keyboard input and inspect screenshots like a human user. This catches qualitative visual and UX issues (spacing, contrast, alignment, typography, borders, and visual clutter) that functional and state checks cannot judge.

## Supported platforms and installation

Folio supports Linux (`x86_64` and `aarch64`) and macOS (Apple Silicon `aarch64`). The Nix flake produces every release artifact directly: two self-contained Linux AppImages and one standalone macOS `Folio.app` bundle, each including the `folio` binary, bundled typefaces, and compiled 886,841-word offline dictionary.

| Platform | Nix system | Release artifact |
|---|---|---|
| Linux x86_64 | `x86_64-linux` | `Folio-<tag>-x86_64.AppImage` |
| Linux ARM64 | `aarch64-linux` | `Folio-<tag>-aarch64.AppImage` |
| macOS Apple Silicon | `aarch64-darwin` | `Folio-<tag>-aarch64-apple-darwin.app.zip` |

### Download a release artifact

Download the artifact for your platform from [GitHub Releases](https://github.com/alexispurslane/folio/releases) and verify its checksum against `SHA256SUMS.txt`.

- On Linux, mark the AppImage executable (`chmod +x Folio-<tag>-<arch>.AppImage`) and run it directly.
- On macOS, unzip `Folio-<tag>-aarch64-apple-darwin.app.zip` and open `Folio.app`.

### Run or build with Nix

```bash
nix run github:alexispurslane/folio           # run Folio directly
nix build github:alexispurslane/folio#release # build the AppImage (Linux) or Folio.app (macOS)
```

### Build and test from source

Enter the Nix development shell so Rust, bundled fonts, and native libraries are configured automatically:

```bash
git clone https://github.com/alexispurslane/folio.git
cd folio
nix develop --command bash -c 'cargo test --workspace --no-fail-fast'
nix develop --command bash -c 'cargo run --release --bin folio'
```

Run a deep release stateful UI property-testing pass:

```bash
nix develop --command bash -c 'FOLIO_PBT_L1_CASES=512 FOLIO_PBT_L2_CASES=96 cargo test --release -p folio-ui --test ui_stateful_pbt -- --nocapture'
```

## Architecture

| Crate | Responsibility |
|---|---|
| `folio-core` | Logarithmic document buffer, incremental Markdown and math parser, live-preview projection, bibliography updater, CUA and Emacs editing engine |
| `folio-typo` | Whole-paragraph line breaking, English hyphenation, hanging punctuation, mathematical typesetting, subpixel glyph cache, off-thread height measurement |
| `folio-cite` | Local Firefox and Zen Browser indexer, encrypted Firefox Sync cloud client, permanent SQLite citation archive, fast fuzzy search, academic style formatter, exporters |
| `folio-spell` | Offline 886,841-word dictionary builder and reader, Markdown-aware prose tokenizer, background spellcheck worker, inline word completion and autocorrect, personal dictionary |
| `folio-ui` | Desktop window shell, custom titlebar, nested split-pane workspaces, GPU document renderer, Settings modal, Outline, Citations, Library, and Spelling minimap |

See [docs/plans/2026-12-08-folio-architecture.md](docs/plans/2026-12-08-folio-architecture.md) for performance budgets and internal invariants, and [AGENTS.md](AGENTS.md) for testing and contributor guidelines.

## License

Released under the [BSD Zero Clause License (0BSD)](LICENSE).
