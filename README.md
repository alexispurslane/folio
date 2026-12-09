# Folio

[![CI](https://github.com/alexispurslane/folio/actions/workflows/ci.yml/badge.svg)](https://github.com/alexispurslane/folio/actions/workflows/ci.yml)
[![Release](https://github.com/alexispurslane/folio/actions/workflows/release.yml/badge.svg)](https://github.com/alexispurslane/folio/actions/workflows/release.yml)
[![License: 0BSD](https://img.shields.io/badge/license-0BSD-blue.svg)](LICENSE)

Folio is a native WYSIWYG Markdown focus writer in Rust for long-form essays and academic manuscripts. It combines Iced 0.14 application chrome with a direct `wgpu` document canvas, print-grade typography, Firefox Sync citation management, and a bundled philosophy spellcheck lexicon.

![Folio writing workspace with Outline sidebar, GPU typeset prose, display LaTeX equation, and Citations inspector](docs/screenshots/hero.png)

## Key features

### Typography

Folio treats every paragraph as a unified geometric block rather than breaking lines greedily word by word. The typography engine shapes text through HarfRust, runs Knuth-Plass optimal line breaking with Liang English hyphenation, aligns optical margins with hanging punctuation, and reads OpenType `MATH` tables from STIX Two Math for inline and display equations.

- Bundled typefaces: iA Writer Quattro, iA Writer Duospace, iA Writer Mono, STIX Two Text, STIX Two Math, and Inter for UI chrome.
- Live typography settings: switch Paper Light, Warm Sepia, and Dark Ink themes, adjust size, leading, and column measure, choose justified or ragged-right text, toggle OpenType ligatures, hyphenation, and hanging punctuation, and inspect changes live in the Font Preview specimen.
- Subpixel GPU rendering: 1/4-pixel horizontal glyph bins, stem darkening, grayscale or RGB LCD subpixel rasterization, and linear-light WGSL blending.

![Folio Settings Typography page in Dark Ink theme showing STIX Two Text live font preview and OpenType controls](docs/screenshots/typography.png)

### Citation management

Type `[@` anywhere in a paragraph to search your citation library, or paste a URL or DOI directly after `[@` to add and cite a new source on the spot. Folio keeps inline citations and the managed bibliography or footnotes synchronized through Hayagriva and CSL 1.0.2.

- Styles and placement: MLA (9th ed.), Chicago Author-Date (18th ed.), and Chicago Notes & Bibliography (18th ed.), in either inline plus bibliography mode or superscript footnote mode.
- Scoped overrides: configure global defaults for new documents in Settings and override individual manuscripts in the right Inspector Citations drawer.
- Automatic enrichment and export: fetch HTML metadata, OpenGraph, Dublin Core, Highwire tags, and Crossref DOI records off the UI thread, and export to Markdown, BibTeX (`.bib`), CSL-JSON (`.json`), Hayagriva YAML (`.yaml`), or self-contained HTML (`.html`).

![Floating citation autocomplete popup over STIX Two Text prose with managed Works Cited bibliography and Citations inspector](docs/screenshots/citations.png)

### Firefox Sync integration

Folio indexes both local Firefox and Zen Browser profiles and cloud Firefox Sync 1.5 accounts into a permanent local SQLite archive so cited sources remain searchable even after browser history expires.

- Local profile snapshots: watches `places.sqlite` and `-wal` files in Firefox and Zen Browser profiles, copies snapshots into temporary directories so the browser never locks, and caches normalized domain favicons.
- Firefox Sync 1.5 cloud client: authenticates with Mozilla accounts over OAuth PKCE, fetches scoped keys (`kSync` / `kXCS`), negotiates Hawk Tokenserver credentials, decrypts `crypto/keys` and bookmark/history BSO records using `aws-lc-rs`, and stores sync tokens with restrictive file permissions.
- Archive controls: filter the Library drawer by All, History, or Bookmarks, see which manuscripts cite each source, and forget individual URLs or entire domains permanently.

![Settings Firefox Sync panel in Warm Sepia over the synced citation Library drawer](docs/screenshots/firefox-sync.png)

### Block-based editing

Every paragraph, heading, list item, blockquote, code fence, math equation, image, table, and divider is an independently measured block stored in an augmented `SumTree`. Raw Markdown reveals itself inline only when the caret enters a span, keeping surrounding prose clean and readable.

- Structured manipulation: reorder blocks with the left drag gripper, click the gripper to convert, duplicate, or delete one or many Shift-selected blocks, insert new blocks from the inline `+` bar, and rely on Notion-style smart `Enter` and smart `Backspace`.
- Split-pane workspaces: drag any tab onto a pane's top, bottom, left, right, or center drop zone to create nested splits or merge tabs across panes, or drive splits from the keyboard.
- Hybrid CUA and Emacs keymaps: defaults to familiar CUA shortcuts plus Emacs line motion (`Ctrl+a`, `Ctrl+e`, `Ctrl+f`, `Ctrl+b`, `Ctrl+k`), with a full Emacs preset (`C-x` / `C-c` prefixes, kill ring with fuzzy search, incremental search, and lossless non-destructive branching undo).
- Philosophy-aware spellcheck: bundles a 372,000-word FST dictionary built from SCOWL and Wiktionary plus curated philosophical terms (`Heidegger`, `Merleau-Ponty`, `Dasein`, `hylomorphism`, `différance`), WGSL red wavy underlines, inline `Tab` completion and autocorrect ghosts, and a zoomed-out Spelling minimap.

![Two-pane split workspace showing typed Markdown blocks, Outline sidebar, WGSL spelling squiggles, and Spelling minimap](docs/screenshots/block-editing.png)

### Performance

Folio keeps raw UTF-8 Markdown in a persistent `ropey::Rope` indexed by a block `SumTree`, shapes only paragraphs intersecting the viewport on the hot path, and runs height convergence, spellcheck, Firefox Sync, and metadata enrichment on background threads over O(1) snapshots. Ordinary keystrokes and smooth scrolling never rebuild the Iced view tree.

![Folio displaying a 205,590-word manuscript across 24 chapters with live Outline navigation and bottom metrics HUD](docs/screenshots/performance.png)

Measured in release mode on `x86_64-linux` (`cargo test --release -p folio-ui --test e2e_workflow verifies_200k_word_open_edit_resize_and_50k_bookmark_search_budgets -- --nocapture`) against a generated 200,000-word (~1.3 MB) manuscript and a 50,000-bookmark index:

| Workload | Budget | Measured (release) |
|---|---|---|
| Open 200,000-word Markdown file to first frame | < 16 ms | 6.74 ms |
| Keystroke edit + paragraph reshape + viewport frame | < 2 ms | 0.35 ms |
| Smooth scroll frame over cached blocks | < 1 ms | 0.032 ms |
| Viewport resize + reflow first frame | < 16 ms | 0.92 ms |
| Fuzzy citation search across 50,000 bookmarks | < 5 ms | 0.62 ms |
| `SumTree` extraction of 50 scattered citations in 200k words | < 250 µs | 2.4 µs |
| Bibliography reconciliation for 50 entries | < 1 ms | 41.6 µs |

### High-assurance development

Folio uses three complementary layers of verification (documented in [AGENTS.md](AGENTS.md)) so every feature is checked from unit logic up to human-perceived visual craft.

![Three-tier verification architecture and captured stateful PBT and mutation testing telemetry](docs/screenshots/high-assurance.png)

1. Tier 1 (red-green TDD, contracts, and mutation testing): red-green TDD tests (128 across five crates) lock in each feature's intended happy-path behavior and edge cases before implementation, while contracts verify internal data-structure invariants. Mutation testing alters production logic on purpose to prove those tests actually catch behavior drift (`17/17` viable `cargo-mutants` caught on split-pane geometry and `13/13` viable semantic fault injections killed across Layer 1 and Layer 2 with `0` survivors).
2. Tier 2 (transitive two-layer model checking): Layer 1 drives thousands of randomized internal state actions against both Folio's complex, heavily cached application state and a naive, uncached reference model of idealized behavior, proving the two stay consistent across caches, tabs, nested splits, text and block edits, undo/redo, and cold relaunches. Layer 2 drives clicks, drags, and text entry against the real Iced widget tree, proving rendered UI state (pane pixel bounds, tab labels, dirty dots, HUD stats, Outline headings, and backdrop isolation) matches the application state. Together, they prove transitively that end-to-end UI behavior matches the idealized model for any sequence of user actions.
3. Tier 3 (headless visual and UX QA critics): autonomous `gemini-4-hydrogen` subagents launch Folio headlessly under Wayland using only mouse and keyboard input and inspect screenshots like a real user. This catches qualitative visual and UX issues (spacing, contrast, alignment, typography, borders, and visual clutter) that functional and state checks cannot judge.

## Supported platforms and installation

Folio supports Linux (`x86_64` and `aarch64`) and macOS (Apple Silicon `aarch64`). Every tagged release builds portable archives containing the `folio` binary, the bundled typefaces, and the compiled `en.fst` spellcheck dictionary.

| Platform | Target triple | Release artifact |
|---|---|---|
| Linux x86_64 | `x86_64-unknown-linux-gnu` | `folio-<tag>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 | `aarch64-unknown-linux-gnu` | `folio-<tag>-aarch64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon | `aarch64-apple-darwin` | `Folio-<tag>-aarch64-apple-darwin.app.zip` and `.tar.gz` |

### Download a release binary

Download the archive for your platform from [GitHub Releases](https://github.com/alexispurslane/folio/releases), verify it against `SHA256SUMS.txt`, unpack it, and run `bin/folio` (or open `Folio.app` on macOS). Folio resolves bundled fonts and `en.fst` automatically relative to the executable.

### Run or install with Nix

```bash
nix run github:alexispurslane/folio
```

### Build and test from source

Enter the Nix development shell so Rust, bundled fonts, and native libraries are configured automatically:

```bash
git clone https://github.com/alexispurslane/folio.git
cd folio
nix develop --command bash -c 'cargo test --workspace --no-fail-fast'
nix develop --command bash -c 'cargo run --release --bin folio'
```

Run a deep release stateful UI PBT pass:

```bash
nix develop --command bash -c 'FOLIO_PBT_L1_CASES=512 FOLIO_PBT_L2_CASES=96 cargo test --release -p folio-ui --test ui_stateful_pbt -- --nocapture'
```

## Architecture

| Crate | Responsibility |
|---|---|
| `folio-core` | Persistent rope `DocumentBuffer`, block `SumTree`, Markdown and math parser, cursor-contextual projection, bibliography reconciliation, CUA and Emacs command engine |
| `folio-typo` | HarfRust shaping, Knuth-Plass line breaking, Liang hyphenation, optical margin alignment, OpenType `MATH` layout, 1/4-pixel glyph atlas, background height convergence |
| `folio-cite` | WAL-safe Firefox and Zen Browser profile reader, Firefox Sync 1.5 cloud client, local SQLite citation archive, lock-free `nucleo` fuzzy index, Hayagriva CSL formatter, exporters |
| `folio-spell` | SCOWL plus Wiktionary FST dictionary compiler (`folio-dict-build`), philosophy-aware Markdown tokenizer, background spell worker, inline ghost predictor, personal dictionary |
| `folio-ui` | Iced 0.14 shell, custom CSD titlebar, nested split-pane tab container, direct `wgpu` document canvas and WGSL shaders, GNOME-style Settings, Outline, Citations, Library, and Spelling minimap |

See [docs/plans/2026-12-08-folio-architecture.md](docs/plans/2026-12-08-folio-architecture.md) for performance budgets and internal invariants, and [AGENTS.md](AGENTS.md) for testing and contributor guidelines.

## License

Released under the [BSD Zero Clause License (0BSD)](LICENSE).
