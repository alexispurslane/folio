# General entity indexing across prose and screenplays

Date: 2026-12-12
Baseline commit: `2e21df2`
Epic ticket: `fol-hmg1`
Related design docs: `docs/plans/2026-12-11-screenwriting.md`, `docs/plans/2026-12-12-jade-screenwriting-feedback.md`

## Goal

Generalize Folio's live screenplay character and location indexer (`ScriptIndexWorker`) into one unified, composable entity indexing system that works across novels, essays, research notes, screenplays, and mixed documents. Keep zero parallel mechanisms: screenplay characters and scene locations become structural extractors feeding the exact same index as general prose entities.

## Locked design decisions

| Decision | Choice |
|---|---|
| Entity declaration and matching | Typing `[[Captain Mara]]` declares and mentions an entity. `EntityIndexWorker` adds it to the active Aho-Corasick dictionary automatically, indexing later plain-prose mentions and aliases across the document. `[[Target\|Display]]` supports custom display text without extra markup elsewhere. No inline category prefixes (`[[loc:...]]` is not used). |
| Categories | Closed 4-variant `EntityCategory` enum: `Character`, `Location`, `Concept`, `Term`. Bare `[[Name]]` defaults to `Character`. Typing `[[` on a non-existent name offers four one-click autocomplete creation rows (`Create as Character`, `Location`, `Concept`, `Term`). Category, canonical name, aliases, and case sensitivity can be edited later in the Entities Inspector modal. |
| Persistence | Explicit entity definitions (`EntityEntry`) live in `DocumentMetadata::entities` inside the singleton `BlockData::DocumentMetadata` block, persisting in `.folio` JSON and `entities:` YAML frontmatter in `.md` files. Uncustomized bare `[[Name]]` entities round-trip through Markdown text alone without forcing metadata writes. |
| Metadata card behavior | When the user creates a non-default category entity via `[[` autocomplete, adds an entity in the sidebar, or edits an entity in the Edit modal on a document without a `DocumentMetadata` block, Folio auto-inserts a normal collapsed `BlockData::DocumentMetadata` card at Block `0` in the same atomic undoable edit. |
| Canvas styling | Unfocused `[[Entity]]` spans render with collapsed delimiters, a quiet dotted underline, and subtle tint (clickable to select the entity in the Entities Inspector). When the cursor enters the span, raw `[[Target]]` or `[[Target\|Display]]` reveals for editing. Plain-prose Aho-Corasick matches remain completely unstyled prose unless highlighted by Entity Focus Pass or Inspector selection. |
| Right Inspector organization | One unified `Entities` tab replaces `RightInspectorTab::Script`, displaying fixed category filters (`All`, `Characters`, `Locations`, `Concepts`, `Terms`), counts, Edit modal, Focus toggle, jump-to-occurrence lists, and screenplay timing stats whenever `script_block_count > 0`. |

## Systems model

```mermaid
flowchart LR
    subgraph Stocks["Authoritative stocks"]
        DOC["DocumentBuffer\nBlocks + DocumentMetadata::entities\nBlockSummary::entity_tag_block_count"]
        HUB["DocumentIndexHub\nO(1) Arc DocumentSnapshot"]
    end

    subgraph Worker["EntityIndexWorker (replaces ScriptIndexWorker)"]
        FAST["O(1) fast path\n0 sweeps when no script,\nno [[ tags, no roster"]
        PA["Pass A: BlockEvalCache (epoch 0)\nScreenplay cues + [[Target|Display]]"]
        DICT["Merged AhoCorasick dictionary\nLeftmostLongest whole-word\n64-bit dictionary_fingerprint"]
        PB["Pass B: BlockEvalCache (epoch = fp)\nPlain-prose hits outside tags/cues"]
        CACHE["SharedEntityIndexCache\nArcSwap<EntityIndexSnapshot>"]
    end

    subgraph UI["O(viewport) UI consumers"]
        INSP["Right Inspector: Entities tab"]
        AUTO["Inline [[ and script autocomplete"]
        EDIT["Centered EditEntity + Rename modal"]
        FOCUS["Entity Focus Pass (35% dim)"]
    end

    DOC --> HUB --> FAST
    FAST --> PA --> DICT --> PB --> CACHE
    CACHE --> INSP
    CACHE --> AUTO
    CACHE --> EDIT
    CACHE --> FOCUS
```

## Scaling and architectural invariants

1. `DocumentBuffer` and `BlockSumTree` store zero derived entity occurrence tables. `BlockSummary` adds one 4-byte counter, `entity_tag_block_count: u32`, tracking blocks whose text contains `"[["`, directly mirroring `script_block_count: u32`.
2. When `script_block_count == 0`, `entity_tag_block_count == 0`, and `DocumentMetadata::entities` is empty, `EntityIndexWorker` clears any stale snapshot in `O(1)` with zero `BlockEvalPool` sweeps.
3. Typing `[[Captain Mara]]` never mutates `DocumentMetadata` from a background worker and never injects surprise edits into the undo log. Undoing `[[Captain Mara]]` cleanly removes an uncustomized entity from the sidebar.
4. `EntityIndexWorker` uses two `BlockEvalCache` stages over `BlockEvalPool::global()` with `DocumentSnapshot::composed_delta_since` (`<= 256` dirty blocks):
   - Pass A caches per-block structural screenplay facts and parsed `[[...]]` spans keyed by `(block.generation, 0)`.
   - Pass B caches per-block Aho-Corasick prose matches keyed by `(block.generation, dictionary_fingerprint)` and skips byte ranges covered by `[[...]]` tags or screenplay `Character`/`SceneHeading` cues so occurrences are never double-counted.
5. `EntityIndexSnapshot` keeps declared occurrences (screenplay cues and `[[...]]` tags) separate from plain-prose Aho-Corasick hits. Screenplay `line_count`, `word_count`, and `scene_count` stay identical to today, while prose hits integrate cleanly into jump lists, Entity Focus Pass, and opt-in Semantic Rename previews.
6. UI rendering, scrolling, hit-testing, and hover stay strictly `O(viewport)`.

## Core data structures and persistence

### `folio-core` types

- `EntityCategory`: `Character | Location | Concept | Term` (`#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]` with `#[serde(rename_all = "lowercase")]`).
- `EntityEntry`:
  - `canonical_name: String`
  - `category: EntityCategory`
  - `aliases: Vec<String>`
  - `case_sensitive: bool` (`#[serde(default)]`)
- `DocumentMetadata::entities: Vec<EntityEntry>` (`#[serde(default, skip_serializing_if = "Vec::is_empty")]`).
  - `DocumentMetadata::is_empty()` returns `true` only when scholarly fields, title-page fields, and `entities` are all empty.
  - YAML frontmatter serializes `entities:` cleanly without external YAML crates:
    ```yaml
    entities:
      - name: Captain Mara
        category: character
        aliases: [Mara, The Captain]
      - name: Harbor Diner
        category: location
        case_sensitive: true
    ```
- `parse_entity_tags(raw: &str) -> Vec<EntityTagRange>`:
  - Matches `[[Target]]` and `[[Target|Display]]` outside backtick code spans and escaped `\[[`.
  - Rejects empty targets, newlines inside tags, and unclosed brackets.
  - Produces exact UTF-8 byte ranges for `raw_range`, `target_range`, and `display_range`.

### Live preview projection and canvas rendering

- Add `InlineStyle::ENTITY_TAG` bitflag and `EntityTagSpan { raw_range, display_range, target_name }` on `ProjectedBlock` in `crates/folio-core/src/markdown/projection.rs`.
- Unfocused spans collapse `[[`, `Target|`, and `]]` and render display text with a quiet dotted underline and subtle theme-aware tint across Paper Light, Warm Sepia, and Dark Ink.
- Clicking an unfocused `[[Entity]]` span reuses the `doc_widget` unfocused-link hit-test path to open the Right Inspector `Entities` tab and select that entity.
- Focused spans (cursor inside `raw_range`) reveal raw `[[Target]]` or `[[Target|Display]]` with lossless raw-to-display cursor mapping.

## Ticket plan

| Ticket | ID | Scope | Dependencies | Verification level |
|---|---|---|---|---|
| E1 | `fol-tszu` | Core `EntityCategory`, `EntityEntry`, `DocumentMetadata::entities` JSON + YAML persistence, `parse_entity_tags`, `BlockSummary::entity_tag_block_count`, and `project_block_data` `[[...]]` projection | None | Level 2 PBT + `cargo mutate` |
| E2 | `fol-fkro` | Unified two-pass `EntityIndexWorker` + `SharedEntityIndexCache` (Aho-Corasick + screenplay extractors + unified Semantic Rename planner), replacing `ScriptIndexWorker` | `fol-tszu` | Level 2 differential oracle PBT + 200k-word perf budget + `cargo mutate` |
| E3 | `fol-nbxs` | Unfocused `[[Entity]]` dotted-underline rendering, click-to-inspect, and `[[` inline autocomplete with 4-category creation | `fol-fkro` | Level 1 + Layer 2 Simulator tests + `cargo mutate` |
| E4 | `fol-rsao` | Unified Right Inspector `Entities` tab, centered `ActiveOverlay::EditEntity` modal (rename, category, aliases, case sensitivity), auto-inserted collapsed `DocumentMetadata` card, and generalized Entity Focus Pass | `fol-fkro`, `fol-nbxs` | Level 1 + Layer 2 Simulator tests + `cargo mutate` |
| E5 | `fol-a18s` | Level 3 stateful PBT (`ReferenceUiModel` + `oracles.rs` + `layer2.rs`), `cargo mutate` + semantic fault calibration (EF1 to EF4), and Tier 3 Sway visual QA across 3 themes | `fol-rsao` | Level 3 PBT + `cargo mutate` + Tier 3 Sway QA |

## Verification and semantic fault calibration

In addition to `cargo mutate` (0 viable survivors across `entity_tags.rs`, `entity_index/`, `metadata.rs`, and `entities_inspector.rs`), E5 calibrates four targeted semantic faults:

- `EF1`: Dropping `entity_tag_block_count` updates during edits or undo (caught by `check_invariants` and `EntityIndexWorker` oracle).
- `EF2`: Double-counting a `[[Captain Mara]]` tag as both a declared tag and a plain-prose Aho-Corasick hit (caught by differential oracle).
- `EF3`: Mutating `DocumentMetadata` when typing a bare `[[Name]]` tag (caught by undo-stack and metadata-card tests).
- `EF4`: Failing to update `[[OldName|Custom]]` target while preserving `Custom` display text during Semantic Rename (caught by rename tests and Layer 1 model).
