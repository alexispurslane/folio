# Folio architecture and implementation plan

Folio is a native WYSIWYG Markdown focus writer built in Rust with **Iced** for the window, IME, draggable split-pane tab bars, and virtualized citation drawers, paired with a direct **`wgpu` `Primitive`** canvas for the document surface.

## Performance and quality targets

| Metric | Target | Workload definition |
|---|---|---|
| Keystroke compute time | < 2 ms | CPU and layout work from keypress to GPU draw commands on a 200,000-word (~1.3 MB, ~3,000-paragraph) Markdown file |
| Open-to-first-frame time | < 16 ms | Opening a 200,000-word file or resizing the viewport to the first crisp rendered frame |
| Autocomplete latency | < 5 ms | Fuzzy search across 10,000 to 100,000 synced Firefox bookmarks off the UI thread |
| Print-grade typography | All four | OpenType GSUB/GPOS via HarfRust, Knuth-Plass plus Liang hyphenation and hanging punctuation, 1/4-pixel subpixel X bins, WGSL linear-light blending with stem darkening |

## Systems model: stocks, boundaries, and flows

Folio separates authoritative stocks from derived views and separates the 200,000-word document canvas from the virtualized application chrome.

### Authoritative stocks

| Stock | Owner crate | Representation | Primary invariant |
|---|---|---|---|
| Document stock (`DocumentBuffer`) | `folio-core` | Persistent B-tree rope (`ropey::Rope`) plus a block-height Fenwick/B-tree index (`BlockHeightTree`) | Raw UTF-8 Markdown is the sole source of truth. Block spans cover `0..rope.len_bytes()` contiguously without overlap. |
| Citation stock (`CitationStore`) | `folio-cite` | Local SQLite database in WAL mode with FTS5 plus an immutable `nucleo` snapshot | Every citation key is unique and maps cleanly to a bookmark or manual entry. Document usage rows reflect only opened or saved Folio documents. |
| Workspace layout stock (`WorkspaceLayout`) | `folio-ui` | Binary split tree of leaf panes, each holding an ordered tab list and active tab index | Every pane holds at least one tab (closing the last tab collapses the split unless it is the final root pane). Each tab references one open document ID and keeps its own viewport scroll and cursor state. |

### Crate layout and boundaries

1. `folio-core`: owns `DocumentBuffer` (persistent rope, block boundaries, `BlockHeightTree`, O(1) immutable snapshots, undo/redo history), incremental Markdown and LaTeX math parser (CommonMark, GFM tables, footnotes, YAML frontmatter, Pandoc citations, inline/display math, inline images), cursor-contextual live-preview projection (`DisplayProjection`), managed bibliography/footnote Markdown block rewriter, and the pure Emacs keybinding and kill-ring command engine (with optional CUA preset).
2. `folio-typo`: owns the pure-Rust typography stack (`HarfRust`, `Parley`, `Fontique`, `Skrifa`, `Zeno`/`Swash`), Knuth-Plass optimal paragraph line breaker, Liang dictionary hyphenation (`hyphenation`), hanging punctuation, pure-Rust OpenType `MATH` table equation layout (`STIX Two Math` / `Latin Modern Math`), 1/4-pixel subpixel glyph atlas packer with stem darkening and optional RGB LCD filtering, and the background `HeightConvergence` worker.
3. `folio-cite`: owns the WAL-safe Firefox `places.sqlite` snapshot watcher, local SQLite (WAL + FTS5) citation and document-usage store, on-first-cite asynchronous web metadata enrichment (`<meta>`, OpenGraph, Dublin Core, Highwire tags, DOI/CrossRef), lock-free `nucleo` fuzzy search index, `hayagriva` + `citationberg` CSL 1.0.2 formatter (MLA and Chicago inline+bibliography or footnote mode), and portable exporters (Markdown, BibTeX, CSL-JSON, Hayagriva YAML, self-contained HTML).
4. `folio-ui`: owns the Iced application shell, draggable split-pane tab container with edge split drop zones, direct `wgpu` `Primitive` custom document widget (`DocumentWidget` + `DocumentPipeline` with WGSL linear-light blending, typewriter scrolling, paragraph/sentence focus dimming, and curated light/sepia/dark themes), declarative `InputMethod` IME handling, fading stats HUD, heading outline drawer, floating `[@` citation autocomplete popup, Document Citations drawer, and virtualized All Bookmarks drawer with document-usage tags.

## Hot paths and concurrency rules

- Ordinary typing and scrolling stay inside `DocumentWidget`. The widget edits `DocumentBuffer`, re-parses and re-shapes only the single dirty paragraph (< 0.1 ms), updates `BlockHeightTree` in O(log B), and calls `shell.request_redraw()` without publishing an Iced `Message`. Iced skips `Application::view()` on ordinary keystrokes.
- Only cross-boundary events publish an Iced `Message`: typing `[@` to open or filter citation autocomplete, pressing `Tab` to insert a citation, switching panes or tabs, saving, toggling settings, or updating a throttled word count.
- Background workers never acquire locks on the UI thread. `HeightConvergence` reads O(1) `Arc` rope snapshots and sends exact block heights over a bounded channel. `FirefoxSync` watches `places.sqlite-wal` mtime, copies `places.sqlite`, `-wal`, and `-shm` to a temporary directory, writes updates into local SQLite, and publishes a new immutable `nucleo` snapshot via `ArcSwap`.
- Managed bibliography and footnote blocks live between `<!-- folio:bibliography:start -->` and `<!-- folio:bibliography:end -->` markers inside the `.md` file and update deterministically when citations or the global MLA/Chicago style change.

## Contracts and verification strategy

- Core data structures (`BlockHeightTree`, `DocumentBuffer`, `DisplayProjection`, `SplitTree`, `GlyphAtlas`) document their invariants and expose a single `check_invariants(&self)` method compiled into debug and test builds.
- Every feature follows red-green TDD: write failing behavioral tests first, verify they fail for the right reason, implement the smallest clean code, verify the full workspace test suite stays green, and commit atomically with ticket updates.
- Dedicated performance tests verify < 2 ms keystroke edit+parse+shape latency and < 16 ms viewport open/resize latency on a real generated 200,000-word Markdown file, plus < 5 ms fuzzy citation search over 50,000 synthetic bookmarks.
