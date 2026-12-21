# Folio

[![CI](https://github.com/alexispurslane/folio/actions/workflows/ci.yml/badge.svg)](https://github.com/alexispurslane/folio/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/alexispurslane/folio)](https://github.com/alexispurslane/folio/releases/latest)
[![License: 0BSD](https://img.shields.io/badge/license-0BSD-blue.svg)](LICENSE)

Folio is a native Markdown focus writer in Rust designed for long-form fiction, nonfiction, and screenplays. 

It combines elegant whole-paragraph typography, live document transclusion, automatic citations powered by your browser history, direct publishing to Substack and [standard.site](https://standard.site), powerful editing tools for spellcheck and find/replace, entity tracking, industry-standard screenwriting format support, structural editing, live document overviews, and multimedia support in one desktop app.

All of these features are unified by an editing model centered on orthogonal, composable typed blocks, keeping features from clashing with each other, and an interface that switches seamlessly between a dense yet clear workbench mode and a clean, distraction-free focus mode.

Folio renders on the GPU (`wgpu`) or on the CPU (`tiny-skia`).

![Folio Workbench workspace in Paper Light showing the Unified Document Map, GPU typeset prose with centered italic blockquote, display LaTeX equation, editorial comment marker, and Citations inspector](docs/screenshots/hero.png)

## Key features

### Typography, themes, and rendering

Folio formats each paragraph as a whole rather than breaking lines one word at a time. Whole-paragraph justification (Knuth-Plass) pairs with English hyphenation so lines keep even spacing without wide rivers. Optical hanging punctuation nudges commas, periods, and quotes slightly into the margins so column edges look straight. Block quotations render as symmetrically indented italic prose in softer ink without a left bar. Nested emphasis inside a quote switches back to upright roman.

- Bundled typefaces: Folio ships seven recommended article fonts (iA Writer Quattro, iA Writer Duospace, iA Writer Mono, Iosevka Etoile, Iosevka Comfy Duo, Courier Prime, and STIX Two Text), STIX Two Math, and Inter for UI chrome. Pure-Rust font discovery loads them with no external font setup.
- Four WCAG AA themes: switch between Paper Light, Warm Sepia, Dark Ink, and pure-black OLED Black. Borderless Workbench sheet chrome, Tonal Focus Wash on split panes and drawers, and zero-idle motion keep visual noise low.
- Built-in LaTeX math and global scripts: write inline math like `$E = mc^2$` or centered display equations directly on the page. Folio supports CJK spaceless wrapping, RTL logical line layout, and COLR/CPAL and BGRA color emoji. Smart quotes and dashes revert on one Backspace, and a cursor-anchored picker inserts Unicode symbols and emoji.
- Dual rendering engines: Folio draws documents on the GPU with a custom `wgpu` WGSL shader. In VMs or unsupported environments, it falls back to a compiled-WGSL pure-CPU `tiny-skia` renderer that's been custom patched for maximum performance even on ancient hardware.
- Live typography controls: adjust font family, font size, line height, column width, body alignment, heading alignment, and grayscale or RGB subpixel rasterization. Toggle OpenType ligatures, hyphenation, and hanging punctuation while watching the live preview update.

![Folio Settings Typography page in Dark Ink showing all six Settings tabs, live STIX Two Text preview, and unified dropdown controls](docs/screenshots/typography.png)

### Block-based editing, annotations, and spellcheck

Folio stores every document as canonical lossless Markdown (`.md`). Supported block types include paragraphs, headings (H1 through H6), bullet and numbered lists, blockquotes, GFM callouts (`Note`, `Tip`, `Important`, `Warning`, `Caution`), fenced code, display LaTeX, images, playable videos (`ffmpeg`), tables, a singleton YAML Document Metadata card, dividers, managed bibliographies, screenplay elements, and document transclusions. Raw Markdown markers appear only inside the span where your cursor sits.

- Direct block controls and floating toolbar: drag any block by its left handle to reorder it. Click or Shift-select handles to convert, duplicate, or delete multiple blocks at once, or open the fuzzy frecency picker to insert anywhere. Selecting prose opens a floating formatting bar (`B`, `I`, `U`, `S`, and an inline Link URL editor), and unfocused links open on click, preserving fast hypertext navigation.
- Editorial flags and margin comment decks: mark any block with Todo, Critique, Synopsis, Omitted, or Alt flags. Attach multi-line threaded comments in the right margin, saved losslessly in the Markdown file.
- Slash commands: type `/` at the start of a block and a popup lists the block types you can turn it into. Keep typing to narrow the list (`/quote`), then press `Enter` or `Tab`, or click a row. `Esc` closes the popup and leaves the text as you typed it.
- Nested split-pane workspaces: drag any tab onto a pane edge to build nested splits distinguished by Tonal Focus Wash.
- Autosave you can rely on: Bounded 1-second atomic autosave tracks crash-window hashes, tab dirty dots, and Save prompts so edits never vanish. Model checking ensures that as long as your disk itself hasn't failed, you won't lose more than 1 second of edits.
- Hybrid CUA and Emacs keymaps: the default preset pairs standard CUA shortcuts with Emacs line motion (`Ctrl+a`, `Ctrl+e`, `Ctrl+f`, `Ctrl+b`, `Ctrl+k`). A full Emacs preset adds a kill ring, fuzzy yank search, incremental search, `Ctrl+Shift+Up/Down` block selection, and branching undo. Shifted motions select as they move: `Ctrl+Shift+f/b/n/p/a/e/v` and `Alt+Shift+f/b` in Emacs mode, and `Ctrl+Shift+n/e` and `Alt+Shift+f/b` in Hybrid CUA, where `Ctrl+Shift+f/p/a/b` keep Find, the palette, Select All and the workbench toggle (`C-c w` or `Super+Shift+b` in Emacs mode). `Ctrl+Shift+k` links the selection, or the word at the caret, in both keymaps.
- Offline academic spellcheck: Folio bundles an 886,841-word FST dictionary that knows scholarly terms (`Heidegger`, `Merleau-Ponty`, `Dasein`, `hylomorphism`, `différance`) and skips code, math, URLs, and citations. Typos show wavy underlines, right-click fixes, `Tab` ghost completions, off-thread `Fix All` with cancel, and red markers in the Unified Document Map. 
- Tables export to CSV or XLSX and bibliographies export to six formats from their hover menus.

![Two-pane Tonal Focus Wash split in Paper Light showing the Spelling drawer, Document Metadata card, GFM Note callout, Markdown table, floating selection toolbar, academic spellcheck underlines, and Todo margin indicator](docs/screenshots/block-editing.png)

### Document transclusion and live file sync

Insert a Transclusion block (`![[path/to/file.md]]`) to embed another Markdown file inline inside your manuscript.

- Subtle visual framing: transcluded blocks expand in context with gentle dimming. Move the pointer over the transclusion to reveal its rounded frame and upper-right `Change...` button.
- Inline editing and zero-I/O live sync: click inside transcluded prose to edit the target file directly with full undo and redo. An in-memory `TransclusionSyncWorker` streams edits from an open target tab into every parent document without disk I/O or dirtying the parent.
- External filesystem watcher and conflict banners: a separate `FileSyncWorker` watches open files and closed transclusion targets with a 60 ms burst debounce and SHA-256 self-write suppression. Clean files reload automatically on external disk changes. Dirty files and conflicted transclusions display a non-blocking banner with `Reload from disk` and `Keep my edits` actions.

![Warm Sepia split workspace showing a hovered Document Transclusion block inside chapter-four.md with rounded frame and Change button alongside the live target document methodology.md](docs/screenshots/transclusion.png)

### Command Palette and focus workflow

Press `Ctrl+Shift+P` (or `M-x` in Emacs mode) to open the Spotlight Command Palette from anywhere in Folio.

- Fuzzy frecency search: search across application commands, open tabs, manuscript headings, themes, and fonts. Results rank by frecency and show live CUA or Emacs shortcut badges.
- Focus tools: combine paragraph or sentence focus dimming with typewriter scrolling and Focus Veil chrome dimming. Track writing sprints with the status-bar Session Timer popover, or insert symbols from the cursor-anchored Unicode and Emoji picker.

![Warm Sepia workspace in Iosevka Etoile showing the centered Spotlight Command Palette over prose with smart quotes, em dashes, and color emoji](docs/screenshots/command-palette.png)

### Screenwriting

Folio includes native screenwriting inside the same Markdown buffer, formatted with bundled Courier Prime and US Letter or A4 column geometry.

- Screenplay element set: write Scene Headings, Action, Character, Parenthetical, Dialogue, Transition, Shot, and side-by-side Dual Dialogue columns. Smart `Enter` advances element types, `Cut ... to:` lines promote to Transitions, `Alt` cycles alternate lines, and `SpellWorker` runs four screenplay hygiene lints.
- Live PDF page-break guides and scene outline: an off-thread paginator draws export-accurate `Page N` hairlines with `(MORE)` and `(CONT'D)` split handling directly on the canvas. The left Unified Document Map shows collapsible scene cards with 1/8th-page timings and total page estimates.
- Industry interchange and PDF export: import Fountain (`.fountain`), Final Draft (`.fdx`), and Fade In (`.fadein` / `.osf`) scripts. Export to Fountain, Final Draft, and print-ready Screenplay PDF with embedded Courier Prime TrueType fonts, title pages, and body page numbers.

![Dark Ink screenplay workspace in Courier Prime showing Dialogue, side-by-side Dual Dialogue columns, live Page 2 PDF page-break hairline, scene Outline with 1/8th-page timings, and Entities inspector](docs/screenshots/screenwriting.png)

### Entity indexing and Focus Pass

An off-thread two-pass `EntityIndexWorker` tracks recurring people, places, ideas, and terms across both prose drafts and screenplays.

- Define once, match everywhere: type `[[` inline to define a new entity on first use and pick its category (`Character`, `Location`, `Concept`, or `Term`) right in the autocomplete popup. The full workflow stays available even in focus mode. After you define an entity, Folio finds every plain-prose reference to it and to any aliases configured in the sidebar automatically. You only need `[[` again for a defined entity when you want autocomplete, and clicking any dotted-underlined tag opens its inspector.
- Sidebar and frontmatter management: organize all four categories (`Characters`, `Locations`, `Concepts`, and `Terms`) and their aliases in the Entities drawer or in YAML frontmatter through the Document Metadata card.
- Entity Focus Pass: activate Focus on an entity to keep matching blocks at full contrast and dim the rest of the manuscript. A centered stepper bar jumps between mentions.
- Semantic Rename: rename an entity and its aliases across the whole manuscript from the Edit Entity modal in one atomic undoable edit.

![Pure-black OLED Black workspace showing active Entity Focus Pass on Dr. Mara Vance, dimmed non-matching blocks, floating mention stepper bar, and the four-category Entities inspector](docs/screenshots/entities.png)

### Citations and multi-browser research archive

Type `[@` anywhere in prose to search your citation library. You can also paste a URL or DOI straight after `[@` to save and cite a new source immediately. Folio keeps inline citations, footnotes, and your bibliography in sync automatically.

- Academic styles and exports: format manuscripts in MLA (9th ed.), Chicago Author-Date (18th ed.), and Chicago Notes & Bibliography (18th ed.). Set global defaults in Settings or per-document overrides in the Citations drawer. Background lookup fetches Crossref and web metadata, and exporters write Markdown, BibTeX (`.bib`), CSL-JSON (`.json`), Hayagriva YAML (`.yaml`), and HTML (`.html`).

![Floating citation autocomplete popup over STIX Two Text prose with managed Works Cited bibliography and Citations inspector](docs/screenshots/citations.png)

- Opt-in local multi-browser archive: enable local profile watching for the Firefox family (Firefox, Zen Browser, Waterfox, LibreWolf, Floorp, Mullvad Browser, GNU IceCat) and the Chromium family (Google Chrome, Chromium, Brave, Vivaldi, Microsoft Edge, Arc, Opera, Thorium, Helium). Folio reads WAL-safe temporary snapshots without locking your browser and builds a permanent local SQLite archive with cached favicons.
- Optional Firefox Sync cloud archive: sign in to your Mozilla account in Settings > Integrations to sync bookmarks and history across devices. Folio decrypts sync records locally and stores credentials with `0600` permissions. Filter the Library drawer by All, History, or Bookmarks, inspect manuscript usage chips, and forget individual URLs or whole domains anytime.

![Warm Sepia Settings Integrations modal showing Local Firefox and Chrome browser archive toggles, Firefox Sync, connected ATProto account, and Substack configuration over the synced Library drawer](docs/screenshots/browser-archive.png)

### Direct publishing (ATProto and Substack)

Publish finished essays directly from the titlebar `Publish` button without leaving Folio.

- ATProto (`site.standard`) publishing: sign in with OAuth 2.1 + DPoP (or an app password) to scan existing `site.standard.publication` records on your PDS. Folio infers each publication's format across Leaflet, Offprint, Pckt, GreenGale, and Markpub, uploads deduplicated local images as PDS blobs, and stores published links in a durable document sidecar.
- Substack publishing: connect Substack publications with the bundled Manifest V3 companion browser extension and authenticated localhost bridge, guided by a 3-step onboarding wizard. Folio maps prose, footnotes, and inline math into Substack drafts and renders tables and long equations with a pure-CPU high-DPI PNG rasterizer.

![Dark Ink unified Publish modal pre-filled from YAML metadata listing checked ATProto Leaflet, Offprint, and Substack draft publication targets](docs/screenshots/publishing.png)

### Performance

Folio keeps interactive editing in `O(viewport)` and `O(log B)` so a multi-million-word manuscript feels as responsive as a short essay. Text edits inside a block run in `O(log N)` time, and structural block edits run in `O(log B)` time. Only visible blocks shape on the UI thread. Height measurement, spellcheck, regex search, entity indexing, citation indexing, screenplay pagination, file watching, transclusion sync, and browser archiving run off the UI thread over immutable snapshots. Workers deliver persistent `TreeWriteback` patches over an event-driven `WorkerEvent` stream with zero idle polling.

To set a concrete worst-case floor, the profiler tests a 14,000,000-word torture manuscript (`97.1 MB`, `649,476` blocks, `108,246` headings, and `36,082` images, equations, code blocks, and tables) alongside a homologous `35,000`-word novella (`1,620` blocks, `90` images) using the bundled `886,834`-word binary FST dictionary (`4.9 MB` on disk). Each chart plots geometric means and log-normal Student-t `95%` prediction intervals (`n = 10` for whole-document passes, `n = 50` for edits, jumps, and `1`-block patches, and `n = 360` for continuous uncached scroll frames). Across that `400×` increase in size, every UI-thread upper `95%` prediction bound stays more than `12×` below the `120 FPS` (`8.3 ms`) budget:

- Keystroke plus reshape and frame: `0.20 ms` (`95% PI [0.14, 0.28] ms`)
- Opening the virtualized Unified Document Map: `0.03 ms` (`95% PI [0.02, 0.03] ms`)
- Cold chapter jumps: `0.32 ms` (`95% PI [0.16, 0.65] ms`)
- Continuous scroll into fresh uncached blocks: `0 / 360` dropped frames (`95% PI <= 0.39 ms`, `0.61 ms` max)
- Off-thread whole-document passes and `1`-block patches: `67.8 ms` full regex search, `57.6 ms` Replace All across `36,082` hits, and `116.2 ms` full spellcheck, while single-block edits run incremental `1`-block patches in `0.10` to `0.19 ms`

![Folio performance and asymptotic scaling from a 35K-word novella to a 14M-word, 649K-block, 36K-image torture test](docs/screenshots/performance-scaling.png)

![Folio displaying a 205,851-word monograph across 24 chapters with the proportional Unified Document Map and bottom metrics HUD](docs/screenshots/performance.png)

### High-assurance development

Folio uses three complementary layers of verification (documented in [AGENTS.md](AGENTS.md)) plus compile-time quality gates (`warnings = "deny"`, `clippy::all = "deny"`, complexity caps, file-length caps, and copy-paste duplication checks in `build.rs`).

![Three-tier verification architecture and captured v0.6.0 test, PBT, and multi-platform signed Nix release telemetry](docs/screenshots/high-assurance.png)

1. Tier 1 (specs, contracts, stateless PBTs, and mutation testing): `1,265` tests across all six workspace crates lock in core invariants and behaviors. That suite includes `37` stateless property-based test targets covering 1-step lossless Markdown bijection, Fountain/FDX/Fade In fixed points, 6-driver publish non-loss, autosave durability, SSRF and HTML security, and hybrid PQ signature bit-flip rejection. Mutation testing (`cargo mutate` plus targeted semantic fault injections) proves tests kill real logic regressions.
2. Tier 2 (transitive two-layer stateful model checking): Layer 1 runs `10` randomized swarm profiles against both Folio's cached application state and one naive `ReferenceUiModel` across editing, search, citations, splits, screenwriting, entities, transclusion, autosave, and motion. Layer 2 drives real clicks, drags, keystrokes, and dismissals against live `FolioApp::view()` with headless `iced_test::Simulator`, proving rendered UI state matches application state and the ideal model.
3. Tier 3 (headless visual and UX QA critics): autonomous `gemini-4-hydrogen` subagents operate Folio under headless Wayland (`sway`) with real mouse and keyboard input. Critics inspect 2x HiDPI screenshots across all four themes to catch contrast, clipping, spacing, and alignment flaws that state checks cannot judge.

## Supported platforms, signed releases, and installation

Folio supports Linux (`x86_64` and `aarch64`) and macOS (Apple Silicon `aarch64`). The Nix flake builds and runs the full workspace test suite on all three targets. Each release packages the `folio` binary, bundled typefaces, compiled 886,841-word dictionary, and Substack companion browser extension into a self-contained AppImage or macOS `Folio.app` bundle.

| Platform | Nix system | Release artifact | Detached hybrid PQ signature |
|---|---|---|---|
| Linux x86_64 | `x86_64-linux` | `Folio-<tag>-x86_64.AppImage` | `Folio-<tag>-x86_64.AppImage.sig` |
| Linux ARM64 | `aarch64-linux` | `Folio-<tag>-aarch64.AppImage` | `Folio-<tag>-aarch64.AppImage.sig` |
| macOS Apple Silicon | `aarch64-darwin` | `Folio-<tag>-aarch64-apple-darwin.app.zip` | `Folio-<tag>-aarch64-apple-darwin.app.zip.sig` |

### Download, auto-update, and verify signatures

Download the artifact for your platform from [GitHub Releases](https://github.com/alexispurslane/folio/releases).

- On Linux, mark the AppImage executable (`chmod +x Folio-<tag>-<arch>.AppImage`) and run it directly. Folio's built-in AppImage auto-updater (Settings > Updates) watches GitHub Releases for new versions. Before replacing the binary atomically, it checks the detached hybrid `Ed25519` + FIPS 204 `ML-DSA-65` signature (`<artifact>.sig`) against the compile-time pinned public key in [crates/folio-integrations/release-signing.pub](crates/folio-integrations/release-signing.pub) (fingerprint `04e5818f1e42e787f12659cb794abbcb`) over the exact artifact filename and streaming `SHA-512` digest.
- On macOS, unzip `Folio-<tag>-aarch64-apple-darwin.app.zip` and open `Folio.app`.
- Every release also ships `SHA256SUMS.txt` for manual checksum checks and upgrades from older releases. You can check any artifact locally with the bundled `folio-sign` CLI:

```bash
folio-sign verify crates/folio-integrations/release-signing.pub Folio-v0.6.1-x86_64.AppImage Folio-v0.6.1-x86_64.AppImage.sig
```

### Run or build with Nix

```bash
nix run github:alexispurslane/folio           # run Folio directly
nix build github:alexispurslane/folio#release # build the AppImage (Linux) or Folio.app (macOS)
```

### Build and test from source

Enter the Nix development shell, which configures Rust, bundled fonts, and native libraries automatically:

```bash
git clone https://github.com/alexispurslane/folio.git
cd folio
nix develop --command bash -c 'cargo test --workspace --no-fail-fast'
nix develop --command bash -c 'cargo run --release --bin folio'
```

Run workspace property-based test suites or scoped mutation testing through `xtask`:

```bash
nix develop --command bash -c 'cargo pbt'          # quick pass across all 41 PBT targets
nix develop --command bash -c 'cargo pbt --stress' # deep mutants-profile stress run (L1=512, L2=128)
nix develop --command bash -c 'cargo mutate --diff HEAD~1 --iterate'
```

## Architecture

| Crate | Responsibility |
|---|---|
| `folio-core` | Logarithmic `BlockSumTree` buffer, incremental Markdown, math, and screenplay parser, live-preview projection, bibliography reconciliation, entity indexing, transclusion model, atomic autosave and sidecars, CUA and Emacs editing engine |
| `folio-typo` | Whole-paragraph Knuth-Plass line breaking, English hyphenation, optical hanging punctuation, mathematical typesetting, screenplay pagination and PDF export, pure-CPU block PNG rasterizer, subpixel glyph atlas, pure-Rust font discovery, off-thread height convergence |
| `folio-cite` | WAL-safe local Firefox-family and Chromium-family archive watcher, permanent SQLite citation store, fast fuzzy search, Crossref and web metadata enricher, academic CSL formatter, document and block exporters |
| `folio-integrations` | Shared OAuth 2.1 + DPoP core, encrypted Firefox Sync cloud client, ATProto `site.standard` publication scanner and 5-format publisher, Substack ProseMirror driver and localhost extension bridge, hybrid `Ed25519` + `ML-DSA-65` release signer (`folio-sign`), Linux AppImage auto-updater |
| `folio-spell` | Offline 886,841-word FST dictionary builder and reader, Markdown-aware prose tokenizer, background spellcheck and screenplay hygiene worker, `Tab` ghost completion and autocorrect, off-thread `Fix All`, personal dictionary |
| `folio-ui` | Pure Elm `FolioApp`, borderless Workbench chrome, Tonal Focus Wash split panes, GPU `wgpu` and compiled-WGSL CPU `tiny-skia` renderers, Unified Document Map, live file and transclusion sync workers, Settings, Citations, Library, Entities, Command Palette, and Publish modals |

See [docs/plans/2026-12-08-folio-architecture.md](docs/plans/2026-12-08-folio-architecture.md) for performance budgets and internal invariants, and [AGENTS.md](AGENTS.md) for testing and contributor guidelines.

## License

Released under the [BSD Zero Clause License (0BSD)](LICENSE).
