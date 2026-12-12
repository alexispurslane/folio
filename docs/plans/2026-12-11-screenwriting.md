# Folio screenwriting support design

This document specifies how to add fast screenwriting to Folio through orthogonal, composable typed blocks with no document modes or profiles.

The design draws on a live evaluation of Fade In Professional Screenwriting Software (5.0.15) and maps every adoptable workflow onto Folio's existing boundaries: `BlockSumTree` persisted 1:1 to `.folio` JSON, `DocumentIndexHub`, `BlockEvalPool`, `BlockAnnotations`, `TypographyConfig`, `FocusDimmingMode`, `SearchWorker`, `SpellWorker`, and `UnifiedDocumentMap`.

## 1. Philosophy, invariants, and goals

Folio achieves writing flow through composition of orthogonal building blocks rather than interlocking document-type modes. Screenwriting support honors five non-negotiable pillars.

1. Typed blocks over `.folio` JSON stay the single source of truth. Every screenplay element, including `Action`, is an explicit typed block inside `BlockSumTree`, persisted 1:1 in `.folio` JSON and round-tripped cleanly through Markdown (`.md`), Fountain (`.fountain`), and Final Draft (`.fdx`).
2. Zero document profiles and zero mode flags. There is no "screenplay mode", no `DocumentProfile` switch, and no separate `New Screenplay` document kind. To start writing a script in any document, you type `INT. ` or `EXT. ` at the start of a `Text` block, which promotes it to `SceneHeading`. Pressing `Enter` creates an `Action` block, and from there the script flows naturally across `Action`, `Character`, `Parenthetical`, `Dialogue`, `Transition`, and `Shot`. Pressing `Backspace` on an empty `Action` block returns cleanly to prose `Text`, so prose and script blocks compose freely in the same document.
3. Focus modes and quiet chrome stay intact. Every new control follows the two-surface UI kit and four-role button grammar in [ui-kit.md](file:///home/alexis/Development/folio/docs/ui-kit.md). Script-specific chrome (such as the right-drawer Script tab and script Search scopes) appears strictly when `BlockSummary::script_block_count > 0` and stays invisible in pure prose documents.
4. Typography is block-owned and semantic. Just as `Code` blocks derive monospace typography per block through `mono_framed_typography` in [render_list/mod.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L1407-L1416), screenplay blocks derive `Courier Prime` typography and standard screenplay indents per block from `frame_typo`. Arbitrary per-word font overrides and manual margin hacks stay excluded.
5. Performance stays `O(viewport)` on the UI thread and `O(log B)` on structural edits. Every screenwriting feature meets Folio's 14,000,000-word, 650,000-block floor from [AGENTS.md](file:///home/alexis/Development/folio/AGENTS.md#L16-L33) with zero idle CPU and zero manual roster rebuilds.

### Terminology

Each term below keeps one fixed meaning throughout this document.

| Term | Exact meaning |
|---|---|
| Scene Heading (slugline) | Uppercase structural heading that opens a screenplay scene, typically `INT.` or `EXT.`, a location name, and a time of day (for example, `INT. COFFEE SHOP - DAY`). |
| Action | Present-tense visual description of what happens on screen. Distinct typed screenplay block separate from prose `Text`, so prose and script editing rules never collide. |
| Character cue | Uppercase speaker name above spoken lines, optionally followed by a parenthetical extension such as `(V.O.)`, `(O.S.)`, or `(CONT'D)`. |
| Parenthetical | Short delivery direction wrapped in parentheses between a Character cue and Dialogue (for example, `(quietly)`). |
| Dialogue | Spoken text indented beneath a Character cue or Parenthetical. |
| Transition | Right-aligned uppercase editing cue between scenes (for example, `CUT TO:` or `DISSOLVE TO:`). |
| Shot | Uppercase camera or visual focus line inside a scene (for example, `CLOSE ON THE TICKETS`). |
| Dual Dialogue | Two consecutive Character-plus-Dialogue turns rendered side by side in two columns to show simultaneous speech. |
| Eighth of a page | Standard screenplay scene-length unit where one US Letter screenplay page equals 55 lines of 12 pt Courier (about 1 minute of screen time), divided into 8 equal bands of ~6.875 lines each. |
| Fountain | Plain-text screenplay markup format (`fountain.io`) built on Markdown conventions (`#` sections, `**bold**`, `*italic*`, `_underline_`, `[[note]]`, `= synopsis`, `/* omitted */`, `^` dual dialogue). |
| Boneyard (Omitted) | Passage or scene kept in the document for reference, visually dimmed on canvas, and excluded from exported reading scripts. |
| Alt line | Alternate phrasing stored alongside a block's active text so a writer can cycle between draft variants without losing earlier lines. |

## 2. Systems model: stocks, boundaries, and flows

Folio separates authoritative state (stocks) from read-only derived indexes and stateless interchange adapters. Screenwriting extends existing boundaries with zero document-level mode flags and zero parallel stores.

```mermaid
flowchart LR
    subgraph Interchange["Interchange and export (stateless adapters)"]
        MD["Markdown (.md)\nfolio:* comments"]
        FTN["Fountain (.fountain)\nand Final Draft (.fdx)"]
        PDF["Screenplay PDF\nCourier Prime 12 pt\n(MORE) / (CONT'D)"]
    end

    subgraph Stock["Authoritative stock (folio-core)"]
        BST["BlockSumTree <-> .folio JSON\nFolioDocumentFile + FolioBlockRecord"]
        BLK["Typed BlockData\nProse, 7 Script blocks,\nsingleton DocumentMetadata"]
        ANN["BlockAnnotations\nTodo, Critique, Synopsis,\nOmitted, Alt"]
        BST --- BLK
        BST --- ANN
    end

    subgraph Workers["Derived workers and UI (data-driven over snapshots)"]
        SIW["ScriptIndexWorker\nBlockEvalPool + BlockEvalCache\nO(1) skip when script_block_count == 0"]
        OUT["UnifiedDocumentMap\nOutline scenes, Act folders,\n1/8-page timing via BlockSummary"]
        UI["DocumentWidget + FolioApp\nPer-block Tab/Enter flow, Focus pass,\nSearch scope, Spell lints, Timer"]
    end

    MD <-->|"lossless round-trip"| BST
    FTN <-->|"import and export"| BST
    BST -->|"paginated print export"| PDF

    BST -->|"DocumentEvent (O(1) snapshot)"| SIW
    BST -->|"O(log B) range and height sum"| OUT
    BST -->|"O(viewport) render list"| UI
    SIW -->|"ArcSwap snapshot"| UI
    SIW -->|"ArcSwap snapshot"| OUT
```

### Boundary ownership table

| Boundary | Crate | Owned stock or decision | How screenwriting extends it |
|---|---|---|---|
| `DocumentBuffer` and `BlockSumTree` | `folio-core` | Authoritative ordered blocks, `BlockAnnotations`, `BlockSummary` monoid, undo/redo history, and `O(log B)` edits | Adds 7 typed screenplay block kinds (including `Action`), `BlockFlagKind` bits (`Synopsis`, `Omitted`, `Alt`), `script_block_count` and `scene_heading_count` in `BlockSummary`, `smart_tab`, `cycle_alt`, `SceneHeading` prefix promotion in `try_markdown_prefix_shortcut`, and screenplay transitions in `smart_enter` and `smart_backspace`. |
| `FolioDocumentFile` serialization | `folio-core` | 1:1 `.folio` JSON persistence and lossless `.md` round-trip | Persists unified `DocumentMetadata` as a singleton `BlockData::DocumentMetadata` block (migrating legacy top-level `title_page` records on load) and adds structured `<!-- folio:block ... -->` Markdown round-trip for screenplay blocks. |
| `ScriptIndexWorker` | `folio-core` | Live document-wide Cast roster, Location roster, and recent-speaker lookups | New `DocIndexSubscriber` on `BlockEvalPool::global()` into `BlockEvalCache`, incrementally patched with `composed_delta_since`. Skips in `O(1)` when `script_block_count == 0`. |
| `SearchQuery` and `SearchWorker` | `folio-core` / `folio-ui` | Parallel regex and literal search across blocks | Adds `BlockKindMask` scope filter to `SearchQuery` and `SearchQueryKey`. |
| `SpellWorker` | `folio-spell` | Offline dictionary check and inline word completion | Runs script hygiene lints (empty cues, orphan parentheticals, double spaces, speaker casing drift) exclusively on screenplay blocks through the existing `DocSpellIssue` channel. |
| `folio-typo` layout and PDF exporter | `folio-typo` | Whole-paragraph shaping, `Courier Prime`, `HeightConvergenceWorker`, and layout geometry | Adds per-block `script_block_typography` (beside `mono_framed_typography`), screenplay column indents, uppercase display transform, Dual Dialogue two-column pairing, and paginated screenplay PDF output. |
| `script_io` module | `folio-core` | External screenplay interchange | Pure stateless `.fountain`, `.fdx`, and optional `.fadein` OSF XML importers and exporters over `DocumentBuffer`. |
| `FolioApp`, `DocumentWidget`, `UnifiedDocumentMap` | `folio-ui` | Canvas rendering, autocomplete popup, Focus Dimming, Outline, right drawer, status bar | Adds `BlockPickerGroup::Script`, script autocomplete trigger, speaker Focus Dimming pass, Outline scene cards with `move_block_range` drag-reordering, compact Script Inspector tab (shown when `script_block_count > 0`), and status-bar Session Timer popover. |

## 3. Data model and serialization

### Existing authoritative structures

In [serialization.rs](file:///home/alexis/Development/folio/crates/folio-core/src/document/serialization.rs#L21-L37) and [flags.rs](file:///home/alexis/Development/folio/crates/folio-core/src/document/flags.rs#L17-L22), Folio persists every block 1:1 with its flags and flag-tagged comments:

```rust
pub struct FolioDocumentFile {
    pub format: String,
    pub version: u32,
    pub blocks: Vec<FolioBlockRecord>,
}

pub struct FolioBlockRecord {
    pub id: u64,
    #[serde(flatten)]
    pub data: BlockData,
    #[serde(default, skip_serializing_if = "BlockFlags::is_empty")]
    pub flags: BlockFlags,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<BlockComment>,
}
```

where

- `FolioDocumentFile` = root `.folio` JSON document envelope stored on disk.
- `format` = constant format tag (`"folio"`).
- `version` = schema version integer (`1`).
- `blocks` = ordered sequence of typed blocks mirroring `BlockSumTree`.
- `id` = stable `u64` block identifier preserved across saves.
- `data` = typed `BlockData` enum tagged by `"type"` in snake case.
- `flags` = compact `BlockFlags(u32)` bitset stored on the block.
- `comments` = flag-tagged `BlockComment` vector backed by `BlockText`.

```rust
pub enum BlockFlagKind {
    Todo,
    Critique,
}
```

where

- `Todo` = bit `1 << 0`, marking a block that needs follow-up work.
- `Critique` = bit `1 << 1`, marking a block carrying editorial feedback.

### Minimal additions to the authoritative stock

#### 1. Unified singleton `BlockData::DocumentMetadata` block

Unify screenplay title-page metadata with Folio's existing singleton `BlockData::DocumentMetadata` block inside `BlockSumTree` (zero parallel `DocumentBuffer::title_page` store and zero separate modal editor):

- Extend `DocumentMetadata` with three optional, default-omitted fields: `credit` (for example, `"Written by"`), `draft` (for example, `"First Draft"`), and `contact` (single-line or multi-line contact details).
- Add pure helpers on `DocumentMetadata`: `has_title_page_fields()`, `has_scholarly_fields()`, and `effective_contact()` (returning trimmed `contact` when non-empty, or joining trimmed `email` and `website` with `"\n"`).
- Persist all 13 fields through one unified YAML frontmatter codec (`write_yaml_frontmatter` and `parse_yaml_frontmatter` in `metadata.rs`, writing multi-line `contact` with `|-` block scalar syntax) and natively inside `blocks` in `.folio` JSON. On load, `from_folio_json` migrates any legacy top-level `title_page` field into the singleton `BlockData::DocumentMetadata` block at index `0` (or fills blank fields when a metadata block already exists).
- Render one adaptive inline `DocumentMetadata` card on the canvas: prose documents show scholarly fields first with a quiet `"Show title page fields"` toggle, and documents with `script_block_count > 0` show title-page fields first with a quiet `"Show scholarly fields"` toggle. Populated secondary fields always stay visible so user data is never hidden.
- `File > Title Page & Metadata` and Command Palette `Title Page & Metadata` jump to and focus the existing `DocumentMetadata` block, or insert one at index `0` pre-seeded from headings, file stem, Author settings, and local date (defaulting `credit` to `"Written by"` when `script_block_count > 0`).
- No `document_profile` or `mode` field exists on `FolioDocumentFile`.

#### 2. Seven composable screenplay block kinds (`BlockData::Script`)

Add one grouped variant to `BlockData` alongside Folio's existing prose variants, keeping `Action` separate from prose `Text` and keeping every block flat in `BlockSumTree`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptElementKind {
    SceneHeading,
    Action,
    Character,
    Parenthetical,
    Dialogue,
    Transition,
    Shot,
}

// Added inside `BlockData`:
BlockData::Script {
    kind: ScriptElementKind,
    text: BlockText,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    dual: bool,
}
```

where

- `ScriptElementKind` = closed enum of all seven screenplay block kinds.
- `kind` = screenplay role of this block (`"scene_heading"`, `"action"`, `"character"`, `"parenthetical"`, `"dialogue"`, `"transition"`, or `"shot"` in `.folio` JSON).
- `text` = persistent `BlockText` payload (`Arc<str>` up to 2,048 bytes, promoting to `ropey::Rope` above).
- `dual` = boolean flag (`false` by default, omitted from JSON when `false`) set to `true` only when `kind == ScriptElementKind::Character` to pair this speaker turn side by side with the immediately preceding dialogue turn. Converting a `Character` block to any non-`Character` kind always clears `dual = false` inside the transition owner so invalid `dual` states cannot persist.

| `ScriptElementKind` | Visual behavior on canvas | Uppercase rule | Keep-with-next on export |
|---|---|---|---|
| `SceneHeading` | Full screenplay width, bold optional, extra top spacing (2 lines) | Display-uppercased (and uppercased on input) | Yes (never orphaned at bottom of a page) |
| `Action` | Full screenplay width, `Courier Prime`, ragged-right | Normal case | No |
| `Character` | Indented to character column (~3.7 in from paper left, scaled to canvas measure) | Display-uppercased (and uppercased on input) | Yes (always stays with Parenthetical or Dialogue) |
| `Parenthetical` | Indented between Character and Dialogue (~3.1 in left, ~2.9 in right), auto-parenthesized `(...)` | Normal case | Yes |
| `Dialogue` | Indented dialogue column (~2.5 in left, ~2.5 in right) | Normal case | No (splits across pages with `(MORE)` / `(CONT'D)`) |
| `Transition` | Right-aligned to right margin | Display-uppercased | No |
| `Shot` | Full screenplay width, extra top spacing (1 line) | Display-uppercased | Yes |

Because `Action` is its own block type inside `BlockData::Script`:

- Prose `Text` blocks never change behavior, typography, or `Tab` handling anywhere.
- Non-script code matches `BlockData::Script { text, .. }` in a single arm (staying well within Folio's `cognitive_complexity` and `too_many_lines` Clippy limits), while screenplay layout, `smart_tab`, `ScriptIndexWorker`, and `script_io` match exhaustively on `ScriptElementKind`.
- Checking whether a block is a screenplay block is a single pattern match (`matches!(data, BlockData::Script { .. })`).
- Every screenplay block supports Folio's inline Markdown formatting (`**bold**`, `*italic*`, `_underline_`, `~~strike~~`, links, and inline `[@cite]` citations) and reveals raw inline syntax only when the caret enters the span.

#### 3. Extending `BlockFlagKind` for Notes, Synopses, Omitted blocks, and Alt lines

Extend `BlockFlagKind` in [flags.rs](file:///home/alexis/Development/folio/crates/folio-core/src/document/flags.rs#L19-L22) with three orthogonal, general-purpose flag bits (bits 2, 3, and 4 of `BlockFlags(u32)`):

| Flag | Bit | Purpose in screenwriting | Purpose in general writing | Export behavior |
|---|---|---|---|---|
| `Todo` (existing) | `1 << 0` | Scene or line to-do reminder | Essay revision reminder | Stripped on print, PDF, and FDX export |
| `Critique` (existing) | `1 << 1` | Story note (`[[note]]` in Fountain) | Editorial critique in margin deck | Stripped on print, PDF, and FDX export |
| `Synopsis` (new) | `1 << 2` | Scene or Act summary (`= synopsis` in Fountain), shown as preview line in Outline | Chapter or section summary shown in Outline | Stripped on print, PDF, and FDX export |
| `Omitted` (new) | `1 << 3` | Non-destructive omitted scene or beat (`/* boneyard */` in Fountain), dimmed on canvas | Draft paragraph kept for reference but excluded from final export | Whole block omitted on PDF, FDX, and clean Markdown export |
| `Alt` (new) | `1 << 4` | Alternate phrasing for a dialogue or action line (`Alt` comment in margin deck) | Alternate phrasing for a thesis sentence or opening hook | Active block text exports, and `Alt` comments strip on PDF or FDX |

All existing `BlockAnnotations::check_invariants()` rules stay unchanged with zero new heap allocations on unflagged blocks.

#### 4. Extending `BlockSummary` in `BlockSumTree`

In [sum_tree.rs](file:///home/alexis/Development/folio/crates/folio-core/src/sum_tree.rs#L42-L53), `BlockSummary` tracks monoid counts at every tree node:

```rust
pub struct BlockSummary {
    pub block_count: usize,
    pub total_height_px: f64,
    pub total_words: usize,
    pub non_empty_blocks: usize,
    pub unmeasured_count: usize,
    pub bibliography_entry_count: usize,
    pub heading_count: usize,
    pub min_heading_level: u8,
}
```

where

- `block_count` = number of blocks in the subtree.
- `total_height_px` = summed logical pixel height of every block in the subtree.
- `total_words` = summed word count across the subtree.
- `non_empty_blocks` = count of blocks containing non-empty content.
- `unmeasured_count` = count of blocks still awaiting background height measurement.
- `bibliography_entry_count` = count of managed bibliography entry blocks.
- `heading_count` = count of `BlockData::Heading` blocks in the subtree.
- `min_heading_level` = shallowest Markdown heading level (`1..=6`) in the subtree, or `0` if none.

Add `script_block_count: usize`, `scene_heading_count: usize`, and `omitted_height_px: f64` to `BlockSummary`. These three counters replace every document-profile check with exact `O(1)` and `O(log B)` queries:

- Checking whether any script UI or `ScriptIndexWorker` sweep applies takes `O(1)` (`summary.script_block_count > 0`).
- Counting every scene in a 650,000-block document takes `O(1)`.
- Finding the `k`-th scene or the next scene after block index `i` takes `O(log B)` by skipping subtrees where `scene_heading_count == 0`.
- Computing the exact height of any scene between `scene_start_idx` and `next_scene_idx` takes `O(log B)` with `y_offset_of(next_scene_idx) - y_offset_of(scene_start_idx)` minus the omitted height across that range.

## 4. Editing ergonomics and composable keyboard flow

Folio already handles block-level Markdown prefix promotion and structural editing in [edits.rs](file:///home/alexis/Development/folio/crates/folio-core/src/document/edits.rs) (`try_markdown_prefix_shortcut`, `smart_enter`, `smart_backspace`, `exit_block_below`). Screenwriting flows purely from each block's own type, with no document-level switch.

### Pure block-to-block transition graph

```mermaid
stateDiagram-v2
    Text --> SceneHeading: "Type 'INT. ' / 'EXT. ' / 'INT./EXT. ' / 'I/E. '"
    SceneHeading --> Action: "Enter"
    Action --> Action: "Enter (non-empty)"
    Action --> Character: "Tab on empty line"
    Action --> Text: "Backspace on empty line"
    Character --> Dialogue: "Enter (non-empty)"
    Character --> Action: "Tab or Enter on empty line"
    Dialogue --> Parenthetical: "Tab on empty line (or '(' at col 0)"
    Dialogue --> Action: "Enter"
    Parenthetical --> Dialogue: "Enter or Tab on empty line"
    Transition --> SceneHeading: "Enter"
    Shot --> Action: "Enter"
```

Specific transition rules:

1. Entering a script from any blank `Text` block: typing `INT. `, `EXT. `, `INT./EXT. `, or `I/E. ` (case-insensitive) at column 0 triggers `try_markdown_prefix_shortcut`, which converts that block to `SceneHeading` and uppercases the prefix (just as `# ` promotes to `Heading1` and `> ` promotes to `Quote`).
2. Flowing from `SceneHeading`: pressing `Enter` creates an `Action` block below. From that point on, every screenplay shortcut and transition works automatically because the caret sits in typed screenplay blocks.
3. Typing inside `Action`: pressing `Enter` on a non-empty `Action` block creates another `Action` block. Pressing `Tab` on an empty `Action` block converts it to `Character` and opens the zero-keystroke next-speaker suggestion from `ScriptIndexWorker`. Typing an uppercase line ending in `TO:` (such as `CUT TO:`) inside an `Action` block promotes that block to `Transition` on `Enter` (leaving prose `Text` blocks completely unaffected).
4. Leaving back to prose `Text`: pressing `Backspace` at column 0 of an empty `Action` block downgrades it to `Text` (matching how `Backspace` on an empty `BulletItem` or `Quote` downgrades to `Text`). You can also press `Shift+Enter` / `exit_block_below` or pick `Text` from the Block Menu at any time.
5. Flowing through dialogue: pressing `Enter` on a non-empty `Character` block creates `Dialogue`. Pressing `Tab` on an empty `Dialogue` block (or typing `(` at column 0 of `Dialogue`) converts it to `Parenthetical` with balanced `()` around the caret. Pressing `Enter` inside a `Parenthetical` starts a `Dialogue` block below without splitting the closing parenthesis. Pressing `Backspace` at column 0 of an empty `Parenthetical`, `Dialogue`, `Character`, `SceneHeading`, `Transition`, or `Shot` downgrades cleanly (`Parenthetical -> Dialogue -> Character -> Action -> Text`).
6. `Tab` precedence in [doc_widget/input.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/input.rs#L670): open autocomplete popup accepts first, active word ghost completion accepts second, `DocumentBuffer::smart_tab` runs third only inside screenplay blocks, and normal prose `Tab` stays unchanged in all other blocks.
7. Direct conversion shortcuts stay conflict-free with both CUA and Emacs keymaps: `Alt+1` through `Alt+7` (when the caret sits in a screenplay block, or through Command Palette anywhere) convert directly to `SceneHeading`, `Action`, `Character`, `Parenthetical`, `Dialogue`, `Transition`, and `Shot`. `Ctrl+Shift+D` toggles Dual Dialogue on a `Character` (or its `Dialogue`/`Parenthetical`) block without colliding with Emacs `C-d` (`delete_char_forward`).

### Insert Block and Modify Block popup integration (`PopoverDropdown`)

In [block_picker.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/block_picker.rs#L27-L30) and [popover_dropdown.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/popover_dropdown.rs#L1-L6), Folio already groups multi-variant block families (`Heading` and `Alert`) into unified `PopoverDropdown` button-turns-into-dropdown tiles when the search box is empty, while non-empty fuzzy search matches every individual variant.

- Add `BlockPickerGroup::Script` (`BLOCK_PICKER_GROUP_SCRIPT_ID = "block-picker-group-script"`, trigger label `"Script"`) backed by `SCRIPT_GROUP_MEMBERS` holding all seven screenplay `BlockType` variants (`SceneHeading`, `Action`, `Character`, `Parenthetical`, `Dialogue`, `Transition`, `Shot`).
- In both the `+` Insert Block popup and the left-gripper Modify Block ("Turn into") popup, `build_default_picker_grid` collapses all seven script block types into one `Script` `PopoverDropdown` tile alongside `Heading` and `Alert`. Clicking the tile morphs it in place into an elevated `p.paper` popover card with accent header and selectable rows for each of the seven screenplay block kinds.
- Non-empty fuzzy search in `rank_block_types` matches every individual variant directly through `block_type_keywords` (`"scene heading slugline int ext"`, `"action description stage direction"`, `"character speaker cue"`, `"parenthetical wryly delivery"`, `"dialogue speech lines"`, `"transition cut fade dissolve"`, `"shot camera angle"`), ranked together with Folio's shared frecency bonus in `AppSettings::block_type_usage`.
- When the Modify Block menu opens on a `Character`, `Parenthetical`, or `Dialogue` block, include a quiet `Dual dialogue` toggle row right alongside the block flag toggles (`Todo`, `Critique`, `Synopsis`, `Omitted`, `Alt`) to flip `dual` on that turn's `Character` block.

### Cycling Alt lines

Any block (prose or screenplay) carrying one or more `BlockComment` entries flagged with `BlockFlagKind::Alt` supports three atomic, undoable operations on `DocumentBuffer`:

1. `add_alt(block_idx)`: copies the block's current `BlockText` into a new `BlockComment` tagged `BlockFlags::ALT` and selects the block's text so the writer can type the new phrasing immediately.
2. `cycle_alt(block_idx, direction)`: swaps the block's active `BlockText` with the next or previous `Alt` comment in `O(1)` (`std::mem::swap`, zero string copy) inside one undo entry.
3. `delete_alt(block_idx, comment_idx)`: removes one stored `Alt` comment and clears `BlockFlags::ALT` when no `Alt` comments remain.

`BlockAnnotations` renders right-margin stacked comment decks in [margin_comments.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/app/margin_comments.rs). `Alt` variants stay tucked in the margin gutter until hovered or cycled, working identically for dialogue lines and essay prose.

## 5. Typography, layout, focus dimming, and soft pagination

### Per-block screenplay typography

Folio already derives per-block monospace typography for `Code` blocks in [render_list/mod.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L1407-L1416):

```rust
fn mono_framed_typography(frame_typo: &TypographyConfig, size_mult: f32) -> TypographyConfig {
    let mut code_typo = frame_typo.clone();
    code_typo.article_font = ArticleFont::IaWriterMono;
    code_typo.font_size_px = (frame_typo.font_size_px * size_mult).max(12.0);
    code_typo.alignment = AlignmentMode::RaggedRight;
    code_typo.enable_hyphenation = false;
    code_typo.enable_ligatures = false;
    code_typo.measure_px = (frame_typo.measure_px - 28.0).max(160.0);
    code_typo
}
```

where

- `frame_typo` = the active pane's base `TypographyConfig` from user settings.
- `size_mult` = relative font scale multiplier for framed code blocks (`0.84` to `0.88`).
- `code_typo` = derived `TypographyConfig` applied solely when shaping that block.

Screenplay blocks follow this exact pattern with a sibling helper `script_block_typography(frame_typo, kind)`:

- Selects bundled `ArticleFont::CourierPrime` ([fonts.rs](file:///home/alexis/Development/folio/crates/folio-typo/src/fonts.rs#L22)), `AlignmentMode::RaggedRight`, `enable_hyphenation = false`, `enable_ligatures = false`, `enable_hanging_punctuation = false`, and screenplay line height (`1.2` multiplier scaled from `frame_typo.font_size_px`).
- Never alters `frame_typo` for surrounding `Text`, `Heading`, `Quote`, or `Latex` blocks in the same document.
- Applies standard screenplay column indents as clean ratios of the 6.0-inch screenplay body column (US Letter 8.5 in minus 1.5 in left margin minus 1.0 in right margin = 6.0 in = 60 monospace characters at 10 CPI):

| Element | Standard paper indent (from left edge) | Relative to 6.0 in body column (`left_frac`, `right_frac`) | Alignment |
|---|---|---|---|
| `SceneHeading`, `Action`, `Shot` | 1.5 in left, 1.0 in right (6.0 in width) | `0.00` left, `0.00` right | Left (ragged-right) |
| `Character` | 3.7 in left, 1.0 in right | `0.367` left, `0.00` right | Left |
| `Parenthetical` | 3.1 in left, 2.9 in right (2.5 in width) | `0.267` left, `0.317` right | Left |
| `Dialogue` | 2.5 in left, 2.5 in right (3.5 in width) | `0.167` left, `0.250` right | Left (ragged-right) |
| `Transition` | 5.5 in left, 1.0 in right | `0.00` left, `0.00` right | Right |

Scaling these ratios against `frame_typo.measure_px` keeps screenplays proportional at every window and split-pane width while guaranteeing exact US Letter dimensions during PDF export.

### Dual Dialogue layout on the `wgpu` canvas

When a `Character` block carries the Dual Dialogue flag (paired with the preceding `Character`, optional `Parenthetical`, and `Dialogue` run):

- `folio-typo` shapes both turns at half-measure column widths (`(measure_px - column_gap_px) / 2.0`, with scaled inner offsets for each character cue and parenthetical).
- `render_list` places the left turn at `margin_x` and the right turn at `margin_x + col_w + column_gap_px`, advancing `origin_y` by `left_height.max(right_height)`.
- Pointer hit-testing and text selection use each block's `VisibleBlockRect` with no special-case input math, and both turns stay independently editable in `O(1)`.
- `HeightConvergenceWorker` measures paired blocks deterministically so `BlockSumTree::y_offset_of` stays monotonic and exact.

### Focus dimming and Speaker Focus Pass (in-place Dialogue Tuner)

Fade In's **Dialogue Tuner** isolates one character's lines inside a separate modal window. Folio delivers the same workflow directly on the live canvas by extending `FocusDimmingMode`:

- Keep `Off`, `Paragraph`, and `Sentence` modes unchanged.
- Add an ephemeral, per-pane **Focus Filter** (`SpeakerFocus { canonical_name: String }` or `FlagFocus { flags: BlockFlags }`) driving the existing `is_dimmed` boolean in [blocks.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/blocks.rs#L20) and `prose.rs`.
- When `SpeakerFocus("MARA")` is active:
  - Every `Character` block matching `MARA` (ignoring extensions like `(V.O.)` or `(CONT'D)`) and its immediately following `Parenthetical` and `Dialogue` blocks render at full ink contrast.
  - Every other block renders in `palette.dimmed_ink`, keeping surrounding Action and other speakers faintly legible for scene pacing.
  - A quiet control bar (`MARA (42 lines)  < Prev | Next >  Clear`) built from `kit::match_stepper` and `kit::accent_chip` ([ui-kit.md](file:///home/alexis/Development/folio/docs/ui-kit.md#L11-L31)) lets you step straight through all of Mara's lines and edit them in place.

### Orthogonal soft page-break hairlines

Editing stays continuous on the `wgpu` canvas (never hard multi-page reflow while typing), keeping every frame in `O(viewport)`.

- Add one orthogonal view toggle (`show_page_breaks: bool`, accessible from Command Palette and Settings > Writing, off by default).
- When enabled, the canvas draws subtle horizontal hairlines (`Page 2`, `Page 3`) wherever cumulative non-omitted height crosses integer multiples of `page_body_height_px` (55 lines of `script_block_typography` line height when the document is primarily script blocks, or standard prose page height for essays).
- Because `BlockSumTree::y_offset_of(first_visible_block)` runs in `O(log B)`, finding every page boundary in the viewport costs `O(log B + viewport_blocks)`.
- `Omitted` blocks (`BlockFlags::OMITTED`) do not advance the page counter, so omitted scenes never inflate page estimates.

## 6. Background indexing, Outline, Search, Spell, and UI chrome

### `ScriptIndexWorker` (zero-stale live rosters and autocomplete)

Fade In caches `Characters` and `Locations` inside its document file and forces manual `Rebuild...` clicks when lists go stale. Folio makes stale rosters impossible by deriving them incrementally in the background.

1. `ScriptIndexWorker` implements `DocIndexSubscriber` ([doc_hub.rs](file:///home/alexis/Development/folio/crates/folio-core/src/doc_hub.rs#L127)) and registers on `DocumentIndexHub`.
2. When `snapshot.script_block_count() == 0`, `ScriptIndexWorker` returns an empty snapshot in `O(1)` with zero thread wakeups on prose documents.
3. Otherwise, blocks evaluate in parallel on `BlockEvalPool::global()` into a lock-free `BlockEvalCache<u64, ScriptBlockFact>`, emitting at most one compact fact per screenplay block:
   - `SceneHeading` -> `(intro, normalized_location, time_of_day)`
   - `Character` -> `(canonical_name, extension)`
   - `Dialogue` -> `word_count` (attributed to the nearest preceding `Character` during fold)
   - All other blocks -> `None`.
4. On small edits (`composed_delta_since` up to 256 dirty blocks), `ScriptIndexWorker` evaluates only the dirty slice and splices updated facts into the sorted document fact vector, shifting tail indices by `block_shift()`.
5. `ScriptIndexWorker` publishes an immutable `Arc<ScriptIndexSnapshot>` through `ArcSwap` containing:
   - Sorted `CharacterStats` (`canonical_name`, `line_count`, `word_count`, `scene_count`, `first_block_idx`, `last_block_idx`).
   - Sorted `LocationStats` (`name`, `int_count`, `ext_count`, `scene_indices`).
   - An `O(1)` helper, `predict_next_character(block_idx)`, that walks back at most two `Character` blocks within the current scene (stopping at `SceneHeading`). It ranks the alternating speaker first, then other recent scene speakers, then the full cast roster.

### Unified inline autocomplete

Folio already has caret-anchored floating autocomplete (`self.autocomplete` in `FolioApp`) and inline ghost completion (`active_ghost` in `DocumentWidget`). Extend the trigger enum from citation-only to one closed `AutocompleteTrigger` union:

- `Citation { query }` (triggered by `[@` in any text-bearing block)
- `SceneIntro { prefix }` (at start of `SceneHeading`, offering `INT.`, `EXT.`, `INT./EXT.`, `I/E.`)
- `SceneLocation { prefix }` (after `INT. ` or `EXT. ` in `SceneHeading`, offering document locations from `ScriptIndexSnapshot`)
- `SceneTime { prefix }` (after ` - ` in `SceneHeading`, offering `DAY`, `NIGHT`, `LATER`, `CONTINUOUS`, `MOMENTS LATER`, `MORNING`, `EVENING`)
- `CharacterName { prefix }` (inside `Character`, offering `predict_next_character(block_idx)` even when `prefix` is empty!)
- `CharacterExtension { prefix }` (after `(` in `Character`, offering `(V.O.)`, `(O.S.)`, `(O.C.)`, `(CONT'D)`, `(PRE-LAP)`)

`Tab` or `Enter` accepts the highlighted candidate, `Up` and `Down` move selection, and `Escape` dismisses. One popup widget and one keyboard path serve both citations and script elements.

### Unified Document Outline and Document Map

Extend `DocumentMapBlockKind` in [doc_map/mod.rs](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_map/mod.rs#L46-L60) with screenplay landmarks and silhouettes:

- `SceneHeading { title, timing_label, synopsis }` renders as a readable collapsible landmark inside `UnifiedDocumentMap`, nested beneath `#` and `##` Markdown headings (which serve as Act and Sequence folders).
- Each `SceneHeading` row shows:
  - Scene heading title
  - Optional timing badge in eighths of a page (`3/8 pg`) or estimated minutes (`0:25`), computed in `O(log B)` from `BlockSumTree` heights for visible Outline rows only
  - Optional one-line preview taken from the block's `BlockFlagKind::Synopsis` comment (falling back to the first line of the opening `Action` block when toggled on)
  - Subtle left-edge flag bar when flagged with `Todo`, `Critique`, or `Omitted`.
- `Action`, `Character`, `Parenthetical`, `Dialogue`, `DualDialogue`, and `Transition` blocks draw distinct miniature horizontal silhouettes in the Document Map (centered narrow bars for dialogue, paired columns for Dual Dialogue, right-aligned bars for transitions), showing dialogue-to-action pacing at a glance.
- Dragging any `#` Heading or `SceneHeading` row in the Outline reorders its entire section. Folio computes the contiguous subtree range `start_idx..end_idx` (up to the next heading of equal or higher rank, or next `SceneHeading`) and calls `DocumentBuffer::move_block_range` ([edits.rs](file:///home/alexis/Development/folio/crates/folio-core/src/document/edits.rs#L787)) in `O(log B)` as one undoable edit. Chapters in novels and sections in essays gain the same drag-reordering.

### Compact Script Inspector tab (right drawer)

Following the embedded utility panel archetype in [ui-kit.md](file:///home/alexis/Development/folio/docs/ui-kit.md#L11), add `RightDrawer::Script` alongside `Citations` and `Library`. It appears automatically only when `script_block_count > 0`:

- Segmented toggle (`Cast` | `Locations`) built with `kit::segmented_control`.
- Under `Cast`: virtualized list of characters with line count, word count, and scene count. Click a row to start Speaker Focus Pass (`SpeakerFocus`), or click `Rename` to open the inline semantic rename control.
- Under `Locations`: list of normalized locations with `INT.` and `EXT.` counts. Click a row to cycle through scenes at that location.
- No `Rebuild` button exists because `ScriptIndexWorker` updates live on every edit.

### Semantic `Change Character Name`

Renaming a character updates every matching `Character` block atomically without corrupting substrings inside spoken dialogue:

1. Scans `ScriptIndexSnapshot` (or `BlockEvalPool`) to collect exact byte replacements for every `Character` block whose canonical name matches `old_name`, preserving extensions (`ELIAS (V.O.)` -> `JONAH (V.O.)`).
2. Optionally lists whole-word matches of `old_name` inside `Action` blocks in a checkable preview list (opt-in by default so capitalized homonyms like `MAY` or `BILL` are never overwritten silently).
3. Commits all selected edits in one atomic undoable call to `DocumentBuffer::apply_text_replacements` ([edits.rs](file:///home/alexis/Development/folio/crates/folio-core/src/document/edits.rs#L1098)).

### Block-kind Search and Replace filter

Extend `SearchQuery` and `SearchQueryKey` in [search.rs](file:///home/alexis/Development/folio/crates/folio-core/src/search.rs#L18-L31) with a compact `BlockKindMask(u32)` defaulting to `BlockKindMask::ALL`:

- `CompiledSearchPattern::find_block_spans` rejects non-matching blocks in `O(1)` before scanning text.
- One unified `PopoverDropdown` filter in the Search panel offers `All blocks`, `Body text`, `Headings`, `Quotes`, `Code`, and `Margin comments`, and adds `Scene Headings`, `Action`, `Characters`, `Dialogue`, `Parentheticals`, `Transitions`, and `Shots` whenever `script_block_count > 0`.
- Useful for both scripts (search only `Dialogue` or `Action`) and essays (search only `Headings` or `Quotes`).

### Script hygiene lints inside `SpellWorker`

On screenplay blocks only (zero overhead on prose blocks), `SpellWorker` runs four cheap single-pass checks alongside dictionary lookup and reports them as `DocSpellIssue` entries with a warning accent:

1. Empty `Character` cue not followed by `Parenthetical` or `Dialogue`.
2. Orphan `Parenthetical` not preceded by `Character` or `Dialogue`.
3. Stray consecutive spaces inside screenplay lines.
4. Speaker casing or punctuation drift (for example, trailing space in `MARA `, or `DR MARA` vs `DR. MARA`).

This requires no new UI surface. Issues appear in the existing spellcheck panel, Document Map markers, and right-click quick-fix menu.

### Quiet Session Timer and target popover

Attach a clickable trigger to Folio's existing bottom status bar word counter that opens a compact popover matching the embedded utility panel archetype:

- Displays elapsed session writing time, net words added this session, and net pages added (using screenplay 55-line pages when `script_block_count > 0`, or 250 words per page for prose).
- Offers an optional session target (words or pages, with a subtle progress fill inside the status bar trigger) and an optional countdown timer (`25:00`, `45:00`, custom) with a quiet status-bar badge while active.
- Ephemeral per-session state (never stored in `.folio` documents), directly useful for essays, novels, and scripts alike.

## 7. Interchange and export pipeline

Every interchange adapter is a pure, stateless boundary function reading or constructing a `DocumentBuffer`.

| Format | Direction | Mapping rules |
|---|---|---|
| `.folio` JSON (native) | 1:1 read and write | Exact typed `BlockData` (including singleton `BlockData::DocumentMetadata`), `BlockFlags`, and `BlockComment`. Legacy top-level `title_page` JSON migrates into `BlockData::DocumentMetadata` on load. Zero information loss. |
| Markdown (`.md`) | Lossless round-trip | Standard blocks emit normal CommonMark. Screenplay blocks emit clean readable Markdown prefixed by compact `<!-- folio:block scene_heading -->` (or `action`, `character`, `character dual`, `parenthetical`, `dialogue`, `transition`, `shot`) directives, matching the existing `<!-- folio:flags ... -->` and `<!-- folio:comment ... -->` mechanism in [flags.rs](file:///home/alexis/Development/folio/crates/folio-core/src/document/flags.rs#L505-L602). Singleton `DocumentMetadata` round-trips through one unified YAML frontmatter block covering both scholarly and title-page fields. |
| Fountain (`.fountain`) | Import and export | Maps `Title:` / `Author:` / `Credit:` / `Draft:` / `Draft date:` / `Contact:` headers to and from the singleton `BlockData::DocumentMetadata` block (using `effective_contact()` on export and skipping `DocumentMetadata` in body lines). Maps `#` sections to `Heading`, sluglines to `SceneHeading`, action lines to `Action`, cues to `Character` (`^` -> Dual Dialogue), `(...)` to `Parenthetical`, spoken lines to `Dialogue`, `> ...` / `TO:` to `Transition`, `[[...]]` to `Critique` comments, `= ...` to `Synopsis` comments, and `/* ... */` to `Omitted` blocks. |
| Final Draft (`.fdx`) | Import and export | Maps `<Paragraph Type="...">` elements (`Scene Heading`, `Action`, `Character`, `Parenthetical`, `Dialogue`, `Transition`, `Shot`, `<DualDialogue>`) and `<TitlePage>` cleanly to and from `DocumentBuffer` and its singleton `BlockData::DocumentMetadata` block. Strips `Todo`, `Critique`, `Omitted`, and `Alt` annotations on export (with an optional toggle for `ScriptNote`). |
| Fade In (`.fadein`) | Optional import and export | `.fadein` files are ZIP archives holding Open Screenplay Format `document.xml` (`<paragraphs><para><style basestylename="..."/><text>...</text></para></paragraphs>`). Low-cost stateless adapter if needed later. |
| Screenplay PDF (`.pdf`) | Export | Dedicated paginated layout pass over `folio-typo` using bundled `Courier Prime` at 12 pt, US Letter (8.5 x 11 in) or A4, 1.5 in left margin, 1.0 in top/bottom/right margins (~55 lines/page), top-right page numbering starting on page 2 (`2.`), optional title page read from singleton `BlockData::DocumentMetadata` (with `effective_contact()` fallback and `DocumentMetadata` skipped from body pagination), strict keep-with-next (`SceneHeading`, `Character`, `Parenthetical`, `Shot`), automatic `(MORE)` at bottom dialogue breaks and `CHARACTER (CONT'D)` at the top of the next page (plus automatic `(CONT'D)` when the same speaker resumes after `Action`), Dual Dialogue side-by-side columns, and automatic omission of `Omitted` blocks and `Todo`/`Critique`/`Synopsis`/`Alt` annotations. |

## 8. Features explicitly NOT to add

We rejected each feature below on purpose to protect Folio's composable block model, quiet focus UI, typography discipline, and `O(viewport)` performance.

| Feature to exclude | Why Folio must not adopt it | What replaces it in Folio |
|---|---|---|
| Document profiles, document-type modes, and rigid templates | Profiles create a tangled web of interlocking mode flags that break pure flow and prevent mixing prose and script blocks freely. | Orthogonal typed blocks (with `Action` distinct from `Text`), `INT. ` / `EXT. ` prefix promotion, per-block typography, and `BlockSummary::script_block_count` data-driven UI. |
| Locked page numbers (`10A`, A-pages) and locked scene numbers | Built for on-set shooting schedules once preproduction begins. Maintaining locked page breaks breaks `O(viewport)` continuous editing and forces fragile layout state into the content model. | Optional soft page-break hairlines for drafting. Export to `.fdx` if a script enters studio production locking. |
| 10-color Revision Mode (Blue, Pink, Yellow, Green, Goldenrod, Buff, Salmon, Cherry, Tan paper and `*` bars) | Requires per-character revision spans embedded across every block and pollutes the editor with colored page backgrounds. | Plain `.folio` JSON and `.md` work cleanly with `git diff` and version-control branches. |
| 22-category Production Tagging Window (`Stunts`, `Animal Handler`, `Greenery`, `Mechanical FX`) and 13 production breakdown reports | Line-producer scheduling tools unrelated to writing. Adds massive UI chrome and per-word inline tag trees across the entire document. | Compact `Cast` and `Locations` summaries inside the Script Inspector tab. |
| Batch PDF watermarking, Avid Script-Based Editing, and Open Scheduling Format exports | Studio distribution and post-production pipeline glue with high maintenance cost and zero drafting value. | Clean PDF, `.fountain`, and `.fdx` exports. |
| Arbitrary per-word font face, font size, text color overrides, and manual `Adjust Line Length` margin hacks | Contradicts Folio's semantic typography and whole-paragraph layout model. Manual margin hacks break portability and look sloppy across fonts. | Bundled `Courier Prime` with consistent per-block screenplay element geometry. |
| Binary or proprietary `.fadein` native storage and permanent menu-bar / dockable toolbar chrome | Clashes with Folio's `.folio` JSON + `.md` transparency and two-surface UI kit ([ui-kit.md](file:///home/alexis/Development/folio/docs/ui-kit.md)). | `.folio` JSON 1:1 with `BlockSumTree` and Folio's existing titlebar, Command Palette, and tonal side panels. |
| Separate full-screen Index Cards corkboard layout engine | Duplicates the Outline's scene list, synopses, flags, and drag-reordering in a second parallel layout engine. | Upgrade `UnifiedDocumentMap` Outline with scene cards, `Synopsis` previews, timing badges, and `O(log B)` drag-reordering first. Revisit a board view only if linear Outline reordering proves insufficient. |
| Proprietary cloud sync (`Fade In Access`) and OS-dependent `Table Read` TTS | Introduces cloud lock-in and brittle cross-platform speech-synthesis dependencies outside Folio's local-first Nix philosophy. | Local `.folio` and `.md` files synced with git or Syncthing. Run external TTS tools on exported scripts. |
| Manual `Rebuild Characters` and `Rebuild Locations` buttons | Symptom of a stored copy drifting out of step with the document (a Muratori "stored copy" red flag). | Live incremental `ScriptIndexWorker` over `DocumentIndexHub`. |

## 9. Settled architectural decisions (decision log)

Four core architectural forks were designed twice and settled. Recording the rejected options here keeps future changes aligned with Folio's conceptual model.

| Decision | Chosen design | Rejected alternative | Rationale |
|---|---|---|---|
| Composable blocks vs document profiles | Pure orthogonal typed blocks with `Action` as its own screenplay block kind, `INT. `/`EXT. ` prefix promotion on `Text`, per-block `script_block_typography`, and `BlockSummary::script_block_count` data-driven UI. | Document-level `DocumentProfile` (`Prose` or `Screenplay`) mode switch and `New Screenplay` templates. | Profiles create interlocking mode flags that break Folio's pure-flow composition and prevent mixing prose and script blocks cleanly. |
| Screenplay variants in `BlockData` and block menus | Grouped `BlockData::Script { kind: ScriptElementKind, text: BlockText, dual: bool }` variant, grouped in the `+` Insert Block and Modify Block popups through `PopoverDropdown` (`BlockPickerGroup::Script`) alongside `Heading` and `Alert`. | Seven flat peer variants directly on `BlockData` (growing `BlockData` from 12 to 19 variants). | Keeps non-script match arms concise (under Clippy `cognitive_complexity` and `too_many_lines` gates), makes `is_script_block()` one match, and reuses the unified button-dropdown UI pattern with zero grid clutter. |
| Dual Dialogue in `BlockSumTree` | Flat blocks in `BlockSumTree` with `dual: bool` on the second `Character` block (`dual == false` enforced on all other `ScriptElementKind` values). Unpaired `dual: true` falls back gracefully to normal single-column rendering. | Composite `BlockData::DualDialogue { left, right }` container block holding nested sub-blocks. | Preserves Folio's flat `DocPos(block_idx, byte_offset)` invariant across editing, undo/redo, spellcheck, search, margin comments, and `O(log B)` tree operations, defining unpaired-dual errors out of existence. |
| Title-page metadata storage and editor | Unify `credit`, `draft`, and `contact` into the existing singleton `BlockData::DocumentMetadata` block with one YAML frontmatter codec, adaptive scholarly/screenplay card sections on the inline canvas card, and `OpenOrInsertDocumentMetadata` jump-or-insert wiring (with legacy JSON `title_page` migration on load). | Parallel `DocumentBuffer::title_page: Option<TitlePageMeta>` store, duplicate `<!-- folio:title_page -->` YAML frontmatter parser, and a separate `TitlePageEditor` modal dialog. | Eliminates duplicate title/subtitle/author/date stores and frontmatter collisions, gives every document one metadata source of truth across `.folio`, `.md`, `.fountain`, `.fdx`, and Screenplay PDF, and keeps editing inline on the canvas without an extra modal. |

## 10. Performance budgets, invariants, and verification plan

### Performance budgets (measured against 200k-word scripts and 14M-word torture floor)

| Operation | Complexity target | Budget |
|---|---|---|
| Typing inside any screenplay block (including `Tab` and `Enter` transitions) | `O(1)` block edit + `O(log B)` tree update | `< 1 ms` UI thread |
| Next-speaker prediction and autocomplete filtering | `O(1)` local scan + `O(log C)` over cast size `C` | `< 1 ms` UI thread |
| `ScriptIndexWorker` on a pure prose document (`script_block_count == 0`) | `O(1)` root summary check | `< 0.01 ms`, zero wakeups |
| Cold `ScriptIndexWorker` full sweep on a 200,000-word script | `O(B / M)` parallel across `BlockEvalPool::global()` | `< 20 ms` off UI thread |
| Single-block edit incremental patch in `ScriptIndexWorker` | `O(dirty_blocks)` with `composed_delta_since` | `< 0.2 ms` off UI thread |
| Outline scene list and eighth-of-a-page timing for visible window | `O(viewport_scenes * log B)` with `BlockSummary` | `< 0.5 ms` UI thread |
| Drag-reordering a scene or Act folder in Outline | `O(log B)` with `DocumentBuffer::move_block_range` | `< 0.5 ms` UI thread |
| Screenplay PDF export of a 120-page feature script (~24,000 words) | Single linear pass off UI thread | `< 500 ms` |

### Contracts and invariants

- `BlockSumTree::check_invariants()`: make sure `script_block_count`, `scene_heading_count`, and `omitted_height_px` equal the exact sum of child summaries at every node.
- `BlockAnnotations::check_invariants()`: keeps verifying that every `BlockComment` flag mask (`Synopsis`, `Omitted`, `Alt`) is non-empty and a subset of its block's `BlockFlags`.
- `ScriptIndexWorker`: maintains monotonic `(submitted_seq, completed_seq)` plus `EvalCancelToken`, and matches a fresh full-document recomputation after any incremental `composed_delta_since` splice (differential oracle in `oracles.rs`).
- `DocumentBuffer::check_invariants()`: makes sure `cycle_alt` preserves block IDs, total `BlockText` content conservation (zero silent text loss), and round-trip undo/redo identity, and verifies `dual == false` on every `BlockData::Script` whose `kind != ScriptElementKind::Character`.

### Three-tier verification protocol

1. Tier 1 (red-green TDD and `cargo-mutants`): write failing unit suites first for `INT. `/`EXT. ` promotion from `Text`, `SceneHeading -> Action` and `Action -> Text` transitions, `smart_tab`, `.folio`/`.md`/`.fountain`/`.fdx` round-trip fidelity, `ScriptIndexWorker` incremental splice vs full sweep, `cycle_alt`, semantic `Change Character Name`, `BlockKindMask` search filtering, and PDF pagination (`(MORE)`/`(CONT'D)`, keep-with-next, omitted stripping). Kill every viable `cargo-mutants` survivor.
2. Tier 2 (Layer 1 and Layer 2 headless PBT): add durable `UiAction` variants (`InsertScriptBlock`, `SmartTab`, `ToggleDualDialogue`, `CycleAlt`, `RenameCharacter`, `DragOutlineSection`, `SetSearchBlockScope`) to `ReferenceUiModel` in `crates/folio-ui/tests/ui_stateful_pbt/`. Add differential oracles comparing cached `ScriptIndexSnapshot` and Outline scene timings against fresh recomputations, plus an oracle proving pure prose documents (`script_block_count == 0`) show zero script-only chrome. Add Layer 2 `iced_test::Simulator` checks for autocomplete popups, Speaker Focus Pass, and the Script Inspector tab.
3. Tier 3 (headless Sway visual QA): check `Courier Prime` per-block rendering mixed beside prose `Text` blocks, Dual Dialogue column spacing, optional soft page-break hairlines, right-margin `Synopsis` and `Alt` decks, Speaker Focus dimming contrast, and Outline scene timing badges across Paper Light, Warm Sepia, and Dark Ink.

### Phased implementation roadmap (ready for `tk create`)

1. Phase 1 (Core model and composable typing flow): optional `TitlePageMeta`, 7 screenplay block types (including `Action`), `BlockFlagKind` (`Synopsis`, `Omitted`, `Alt`), `cycle_alt`, `BlockSummary` script/scene/omitted counters, `INT. `/`EXT. ` prefix promotion from `Text`, `Tab`/`Enter`/`Backspace` block transitions, `.folio` JSON and `.md` round-trip, and `BlockPickerGroup::Script`.
2. Phase 2 (Per-block typography and Dual Dialogue): `script_block_typography` (`Courier Prime`, ragged-right, screenplay indents), Dual Dialogue two-column rendering, `Omitted` dimmed styling, optional `show_page_breaks` hairlines, and Speaker Focus Pass (`FocusDimmingMode`).
3. Phase 3 (Live indexing and Outline): `ScriptIndexWorker` (`DocIndexSubscriber` + `BlockEvalPool`), unified caret autocomplete with zero-keystroke next-speaker prediction, `UnifiedDocumentMap` scene cards with eighth-of-a-page timing and `O(log B)` drag-reordering, data-driven right-drawer Script Inspector, and semantic `Change Character Name`.
4. Phase 4 (Search, Spell, Session HUD, and Export): `BlockKindMask` Search filter, `SpellWorker` script hygiene lints on screenplay blocks, status-bar Session Timer popover, `.fountain` / `.fdx` import and export, and paginated screenplay PDF export with `(MORE)` and `(CONT'D)`.
