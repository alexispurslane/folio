# Jade screenwriting feedback follow-up plan

Date: 2026-12-12
Baseline commit: `17df877`
Epic ticket: `fol-dohr`
Related design doc: `docs/plans/2026-12-11-screenwriting.md`

## Context

After the initial screenwriting implementation landed, a working session with Jade (a festival screenwriter) surfaced ten concrete bugs, ergonomic gaps, and PDF export issues. Each item fits Folio's existing architecture without adding document modes, profiles, or parallel mechanisms.

Every fix must keep these core invariants intact:

- `BlockSumTree` stays flat and remains the single source of truth for document state and `.folio` JSON serialization.
- Canvas rendering, scrolling, and typing stay `O(log B + viewport_blocks)`. Any whole-document scan or pagination pass runs off the UI thread over immutable `DocumentSnapshot` clones and publishes results through `WorkerEvent`.
- Screenwriting features stay composable typed blocks with no document-wide mode switches.
- UI controls follow Folio's shared `kit.rs` components and Tonal Focus surface hierarchy.

## Summary of feedback items

| # | Ticket | Item | Type | Priority | Crates | Verification |
|---|---|---|---|---|---|---|
| 1 | `fol-jkak` | Background spell Fix All with progress bar and cancel | bug | P1 | `folio-spell`, `folio-ui` | Level 3 + Sway QA |
| 2 | `fol-j7fw` | Font-independent autocorrect ghost arrow | bug | P1 | `folio-spell`, `folio-ui` | Level 1 + Sway QA |
| 3 | `fol-vgxs` | Import Fountain and Fade In files | feature | P1 | `folio-core`, `folio-ui` | Level 2 + UI tests |
| 4 | `fol-wil9` | Insert a block at the top of a document | feature | P2 | `folio-ui`, `folio-core` | Level 3 + Sway QA |
| 5 | `fol-shwo` | Convert block to DocumentMetadata with confirmation popup | feature | P2 | `folio-core`, `folio-ui` | Level 3 + Sway QA |
| 6 | `fol-zsca` | Continue Dual Dialogue on Enter at end of a dialogue row | bug | P1 | `folio-core`, `folio-typo` | Level 2 + PBT |
| 7 | `fol-eq33` | Case-insensitive `cut ... to:` transition promotion | feature | P2 | `folio-core` | Level 2 + PBT |
| 8 | `fol-3w1v` | Export-accurate PDF page-break guides on contiguous script runs | feature | P1 | `folio-typo`, `folio-ui` | Level 3 + Oracle |
| 9 | `fol-i5dy` | Embed bundled Courier Prime fonts in exported screenplay PDFs | bug | P1 | `folio-typo`, `folio-ui` | Level 2 + PDF inspect |
| 10 | `fol-4zh5` | Render `N.` page numbers on all PDF body pages except title page | bug | P1 | `folio-typo` | Level 1 + PDF inspect |

## Architecture map

```mermaid
flowchart TB
    subgraph Core["folio-core"]
        C3["script_io/fadein.rs (Item 3)"]
        C5["replace_block_with_metadata (Item 5)"]
        C6["smart_enter_dialogue dual check (Item 6)"]
        C7["is_auto_transition cut..to: (Item 7)"]
    end

    subgraph Spell["folio-spell"]
        S1["SpellWorker Fix All job + progress (Item 1)"]
        S2["ActiveWordGhost arrow split (Item 2)"]
    end

    subgraph Typo["folio-typo"]
        T9["Courier Prime TTF PDF embedding (Item 9)"]
        T10["Body page N. headers from page 1 (Item 10)"]
        T8["Shared PdfPaginator break map (Item 8)"]
    end

    subgraph UI["folio-ui"]
        U1["Spell panel progress bar + Cancel (Item 1)"]
        U2["Font-independent ghost arrow draw (Item 2)"]
        U3["File > Import submenu + .fadein open (Item 3)"]
        U4["Top-of-doc insert bar + insert_at index (Item 4)"]
        U5["Cursor-anchored red/muted confirm popup (Item 5)"]
        U8["Off-thread script pagination + canvas guides (Item 8)"]
    end

    S1 --> U1
    S2 --> U2
    C3 --> U3
    C5 --> U5
    T8 --> U8
    T9 --> T10
```

## Item specifications

### 1. Background spell Fix All with progress bar

#### Feedback

Clicking Fix All in the Spelling drawer runs synchronously and freezes the UI instead of running on a background thread with a progress bar like Replace All.

#### Current code and root cause

- `crates/folio-ui/src/app/inspector_view.rs:783-788` renders `kit::secondary_button("Fix All", Message::AutoCorrectAllIssues, p)`.
- `crates/folio-ui/src/app/update_actions.rs:1140` routes `Message::AutoCorrectAllIssues` directly to `FolioApp::autocorrect_all_issues` (`update_actions.rs:1247-1263`).
- `apply_autocorrect_batch` (`update_actions.rs:1265-1304`) loops over every `DocSpellIssue` on the UI thread, calls `self.best_fix_for_issue(issue)` (which runs FST dictionary suggestion lookup per word), and then commits the replacements synchronously. On long manuscripts with many misspellings, suggestion generation blocks frame rendering.

#### Design

Reuse the immutable-snapshot background batch model already used by `ReplaceAllRequest` (`crates/folio-ui/src/search_worker.rs` and `crates/folio-ui/src/app/search_ops.rs:647-725`):

1. Add a `FixAllRequest` command on `SpellWorker` (`crates/folio-spell/src/worker.rs`) carrying `job_id`, `doc_id`, `doc_version`, `snapshot: DocumentSnapshot`, and the current `issues: Vec<DocSpellIssue>`.
2. On the worker thread, resolve replacements chunk by chunk (checking cancellation every `CANCEL_CHECK_INTERVAL` issues or ~64 issues) and verify each `(block, raw_range, word)` against `snapshot`.
3. Emit throttled progress updates (`WorkerEvent::SpellFixAllProgress { job_id, completed, total }`) and a final completion message (`WorkerEvent::SpellFixAllReady { job_id, doc_id, doc_version, replacements }`) through the existing `WorkerEvent` channel.
4. Track `fix_all_in_flight: Option<FixAllProgressState>` on `SpellingUiState`, storing `job_id`, `completed`, and `total`.
5. In `inspector_view.rs`, while `fix_all_in_flight` is `Some`, replace the `Fix All` button with a compact progress bar (sharing one reusable `kit::progress_bar(ratio, width, height, p)` helper extracted from `view_session_progress_bar` in `crates/folio-ui/src/app/session_timer.rs:307`), a `completed / total` label, and a `Cancel` secondary button (`Message::CancelSpellFixAll`). Wire the same shared progress bar helper into Search `Replace All` (`crates/folio-ui/src/app/search_view.rs:154-166`) so both bulk operations show live progress consistently.
6. When `SpellFixAllReady` arrives, check that `job_id` matches, the active document is still `doc_id`, and `doc.version() == doc_version`. If all three match, commit all replacements in one atomic undoable `doc.apply_text_replacements` call. If the document changed or the user switched tabs, discard the batch and show a status toast.
7. Cancel any active Fix All job automatically on document edit, tab switch, close, or `Cancel` press.

#### Acceptance criteria

- Clicking `Fix All` returns control to the UI thread immediately and never blocks input or rendering while suggestions compute.
- The Spelling drawer displays a live progress bar, count, and `Cancel` button during a Fix All run.
- Cancelling or editing the document mid-run aborts the job cleanly with zero partial edits.
- Completing a run applies all confident fixes in one undoable transaction (`Ctrl+Z` reverts the entire batch).
- Small documents still finish cleanly without flicker.

---

### 2. Font-independent autocorrect ghost arrow

#### Feedback

The autocorrect ghost arrow (`->`) disappears when using fonts other than the default prose font.

#### Current code and root cause

- `ActiveWordGhost::display_ghost_text` (`crates/folio-spell/src/ngram.rs:31-40`) formats `GhostKind::Autocorrect` as `format!(" \u{2192} {}", self.replacement)`.
- `emit_active_word_ghost` (`crates/folio-ui/src/render_list/decorations.rs:401-480`) shapes that entire string using `params.typo` (the block's active font, such as `Courier Prime` on screenplay blocks or `STIX Two Text`).
- Bundled fonts that lack glyph `U+2192` drop the arrow or emit a missing glyph box.

#### Design

Separate the arrow glyph from the prose font shaping path:

1. Keep `ActiveWordGhost::display_ghost_text` for completions (suffix only) and return only `self.replacement` (or add a dedicated `replacement_text(&self)` method) when rendering an autocorrect ghost in `decorations.rs`.
2. When `params.ghost.kind == GhostKind::Autocorrect`, render the arrow independently of `params.typo`:
   - Shape `\u{2192}` with the bundled UI font (`FontLibrary::ui_family`, Inter, which always contains `U+2192`), or draw a crisp vector arrow directly into `QuadSink` sized proportionally to `params.typo.font_size_px` and centered vertically on the active line's x-height.
   - Prefer shaping with Inter or drawing crisp vector quads so no external font fallback dependency exists. A direct vector arrow (shaft + two angled strokes or pixel-snapped glyph from Inter) guarantees identical sharpness at every DPI scale.
3. Compute the total ghost width `ghost_w` as `arrow_advance + gap + replacement_w`, size the background paper pill around the combined width, and position the replacement glyphs immediately to the right of the arrow on the exact active line baseline.

#### Acceptance criteria

- The autocorrect ghost arrow renders visibly and crisply in all seven bundled `ArticleFont` presets (`iA Writer Quattro`, `iA Writer Duospace`, `iA Writer Mono`, `Iosevka Etoile`, `Iosevka Comfy Duo`, `Courier Prime`, and `STIX Two Text`), including inside screenplay blocks.
- Completion ghosts (`GhostKind::Completion`) remain unchanged with no arrow.
- Unit tests over every `ArticleFont` preset assert that `emit_active_word_ghost` emits arrow quads with non-zero width before the replacement glyphs.

---

### 3. Import Fountain and Fade In files

#### Feedback

Add import support for `.fountain` and `.fadein` files alongside Folio's existing screenplay exporters.

#### Current code and root cause

- `crates/folio-core/src/script_io/` has `fountain.rs` (`import_fountain`, `export_fountain`) and `fdx.rs` (`import_fdx`, `export_fdx`), with no `.fadein` importer.
- `crates/folio-ui/src/app/document_ops.rs:34-43` (`pick_open_document_path`) and `crates/folio-ui/src/app/widgets.rs:650-674` (`load_document_from_text_checked`) only read UTF-8 text files and silently support `.fountain` and `.fdx` through `File > Open`.
- `crates/folio-ui/src/app/titlebar.rs:750-801` exposes a `File > Export ▸` submenu, while there is no `File > Import ▸` submenu. Users cannot discover script import, and `.fadein` files (binary ZIP archives containing XML) fail UTF-8 reading outright.

#### Design

1. Add `crates/folio-core/src/script_io/fadein.rs` implementing `import_fadein(bytes: &[u8]) -> Result<DocumentBuffer, String>` and `import_osf_xml(xml: &str) -> Result<DocumentBuffer, String>`:
   - A `.fadein` file is a standard ZIP archive containing `document.xml` in Open Screenplay Format (OSF).
   - Decompress `document.xml` from the ZIP archive using the workspace's existing `flate2` crate (supporting ZIP Store method 0 and Deflate method 8 via central directory / local file header parsing with strict uncompressed size cap, such as 64 MiB, to reject zip bombs without adding heavy crate dependencies).
   - Parse OSF `<document>`:
     - Map `<titlepage>` content (title, credit, author, draft date, contact, notes) into a singleton `BlockData::DocumentMetadata` block at index `0` when non-empty.
     - Walk `<paragraphs><para>` elements and read `<style basestylename="..." dual="..." omit="..."/>` (and element attributes used by Fade In 5 exports):
       - `Scene Heading` -> `ScriptElementKind::SceneHeading`
       - `Action` -> `ScriptElementKind::Action`
       - `Character` -> `ScriptElementKind::Character` (with `dual: true` when Fade In marks the second turn as dual dialogue)
       - `Parenthetical` -> `ScriptElementKind::Parenthetical`
       - `Dialogue` -> `ScriptElementKind::Dialogue`
       - `Transition` -> `ScriptElementKind::Transition`
       - `Shot` -> `ScriptElementKind::Shot`
       - `General` / unknown styles -> `BlockData::Text`
     - Convert inline `<text>` style attributes (`b`, `i`, `u`, `bi`, `bu`, `iu`, `biu`) into Folio inline Markdown (`**...**`, `*...*`, `<u>...</u>`).
     - Map omitted paragraphs to `BlockFlags::OMITTED`, and map OSF `<synopsis>` and `<note>` elements onto `BlockAnnotations` (`Synopsis` / `Note` comments).
   - Verify actual XML structure against sample `.fadein` files saved from Fade In 5.0.15 during implementation.
2. Unify file loading for binary and text formats in `crates/folio-ui/src/app/widgets.rs` and `document_ops.rs`:
   - Add `load_document_from_bytes_checked(path: Option<&Path>, bytes: &[u8]) -> Result<DocumentBuffer, String>`.
   - Dispatch `.fadein` (and ZIP magic bytes `PK\x03\x04` when extension is `.fadein`) to `folio_core::import_fadein(bytes)`, `.osf` to `import_osf_xml`, `.fountain` to `import_fountain`, `.fdx` to `import_fdx`, and `.folio` / `.md` as before.
   - Add `".fadein"` and `".osf"` to `pick_open_document_path` (`document_ops.rs:34-43`) and `strip_document_extension` (`crates/folio-ui/src/app/doc_export.rs:14-26`).
3. Add an explicit `File > Import ▸` submenu in `crates/folio-ui/src/app/titlebar.rs` alongside `File > Export ▸`:
   - `Fountain (.fountain)` (`Message::ImportFountain`)
   - `Fade In (.fadein)` (`Message::ImportFadeIn`)
   - `Final Draft (.fdx)` (`Message::ImportFdx`)
   - Add matching entries in `command_palette/catalog.rs` (`Import Fountain`, `Import Fade In`, `Import Final Draft`).
4. Imported screenplay files open in a new unsaved tab titled from the file stem or imported `DocumentMetadata.title` (with `path: None`), so saving prompts for a `.folio` destination rather than silently overwriting the original `.fountain`, `.fadein`, or `.fdx` source file.

#### Acceptance criteria

- `File > Import ▸` offers Fountain (`.fountain`), Fade In (`.fadein`), and Final Draft (`.fdx`), each filtered to its format in the native file picker.
- Opening a `.fadein` or `.fountain` file via `File > Import`, `File > Open`, drag-and-drop, or CLI path opens an editable Folio tab with all screenplay block types, Dual Dialogue pairs, inline bold/italic/underline, title page metadata, and notes preserved.
- Corrupt ZIP headers, missing `document.xml`, and malformed XML return clean user-facing error toasts without panicking.
- Property and fuzz tests cover ZIP parsing and OSF XML decoding edge cases.

---

### 4. Insert a block at the top of a document

#### Feedback

Allow inserting a new block at the very top of a document (before block `0`).

#### Current code and root cause

- `FolioApp::view_block_insert_bar` (`crates/folio-ui/src/app/workspace_view.rs:470-520`) computes `bar_y = (br.y + br.height - 11.0).max(8.0)` and sends `Message::OpenInsertPicker(pane_id, br.block_idx, picker_x, picker_y)`.
- `InsertPickerState` (`crates/folio-ui/src/app/update_actions.rs:337-344`) stores `after_block: usize` and inserts at `after_block + 1`. Because `after_block` is unsigned, insertion index `0` is impossible to express through the `+` bar.

#### Design

1. Replace `after_block: usize` with `insert_at: usize` (valid range `0..=doc.block_count()`) in `InsertPickerState`, `Message::OpenInsertPicker(pane_id, insert_at, x, y)`, and `Message::InsertBlockType(pane_id, insert_at, block_type)`.
2. Existing bottom-edge `+` hover bars pass `insert_at = br.block_idx + 1`.
3. When block `0` is hovered (or the cursor hovers the top margin zone above block `0`), render a matching `+` insert bar along the top edge of block `0` (`bar_y = (br.y - 11.0).max(6.0)`) that sends `Message::OpenInsertPicker(pane_id, 0, picker_x, picker_y)`.
4. Ensure both top-edge and bottom-edge `+` bars never overlap awkwardly on short block `0` rows:
   - Track which edge of block `0` the pointer is closer to (top half / top margin shows the top `+` bar for `insert_at = 0`, bottom half shows the bottom `+` bar for `insert_at = 1`), or show both cleanly when block height exceeds `32 px`.
   - Prefer top-half vs bottom-half edge selection on block `0` so only one `+` divider appears at a time, keeping the canvas visually calm.
5. Update `insert_block_type` in `update_actions.rs` to insert directly at `insert_at.min(doc.block_count())`, placing the cursor at `DocPos::new(insert_at, 0)` (or opening the Metadata card / Image / Video picker when inserting those block types at index `0`).
6. Keep `CommandPalette` insert commands inserting after the focused block (`cursor.block + 1`) as today, and optionally add `Insert Block at Top` to the Command Palette if helpful.

#### Acceptance criteria

- Hovering the top edge of block `0` displays the `+` insert bar above block `0`.
- Picking any block type (Text, Heading, Scene Heading, Document Metadata, Image, etc.) from that picker inserts the new block at index `0`, shifts previous block `0` to index `1`, and places focus on the new block.
- Pressing `Ctrl+Z` removes the newly inserted block `0` and restores the prior document and cursor cleanly.
- `ui_stateful_pbt` models `insert_at = 0` alongside `insert_at = block_idx + 1`.

---

### 5. Convert block to DocumentMetadata with cursor-anchored confirmation popup

#### Feedback

Allow converting an existing block into a `DocumentMetadata` block by erasing the original block's content, preceded by a small confirmation popup anchored under the cursor with the same pill/card shape as the floating selection formatting toolbar: `Yes` as a red primary button (pre-selected) and `No` as a muted button.

#### Current code and root cause

- `BlockType::convertible_all()` (`crates/folio-core/src/document/block.rs:203`) omits `BlockType::DocumentMetadata`.
- `DocumentBuffer::convert_block_type` (`crates/folio-core/src/document/edits.rs:823-848`) and `convert_blocks_type` (`edits.rs:998`) explicitly bail out when `target == BlockType::DocumentMetadata`.
- `crates/folio-ui/src/app/overlays.rs:737` passes `BlockType::convertible_all()` to the Block Menu `Turn into` selector, so Metadata never appears as a conversion target.

#### Design

1. Core mutation (`crates/folio-core/src/document/edits.rs`):
   - Add `DocumentBuffer::replace_blocks_with_metadata(&mut self, block_indices: &[usize], cursor_before: DocPos) -> EditOutcome` (or allow `convert_block_type` / `convert_blocks_type` to accept `BlockType::DocumentMetadata` only through an explicit destructive method so callers cannot accidentally drop text without confirming).
   - Enforce the singleton invariant: if `self.has_metadata_block()` is already true, return a no-op outcome.
   - Replace the targeted block (or contiguous/selected block set) in one undoable `SpliceBlocksOp` with a single `BlockData::DocumentMetadata(Box::default())` at the lowest targeted index, moving the cursor to `DocPos::new(target_idx, 0)`. Undoing (`Ctrl+Z`) restores every erased block and its annotations completely.
2. Block Menu availability (`crates/folio-ui/src/app/overlays.rs` and `update_actions.rs`):
   - Add a helper `convertible_block_types_for_pane(&self, pane_id: PaneId) -> Vec<BlockType>` mirroring `insertable_block_types_for_pane` (`update_actions.rs:444-451`): include `BlockType::DocumentMetadata` in `Turn into` whenever `!self.pane_has_metadata_block(pane_id)`.
   - When the user picks `BlockType::DocumentMetadata` from `BlockMenuConvert` (or Command Palette `Turn into Document Metadata`), do not mutate the document yet. Record the current cursor/pointer window anchor `(anchor_x, anchor_y)` and open the confirmation overlay.
3. Confirmation overlay (`crates/folio-ui/src/app/overlay_state.rs` and `selection_toolbar.rs` / `overlays.rs`):
   - Add a mutually exclusive variant to `ActiveOverlay`:
     `ConfirmConvertToMetadata(ConvertToMetadataConfirmState)` containing `pane_id`, `targets: Vec<usize>`, `anchor_x: f32`, `anchor_y: f32`, and `selected_yes: bool` (initialized to `true`).
   - Add `kit::danger_primary_button(label, on_press, focused, p)` in `crates/folio-ui/src/kit.rs`:
     - Uses a red destructive fill derived from `p.spell_error` across Paper Light, Warm Sepia, and Dark Ink, with accessible light foreground text (`Color::WHITE` / high contrast), hover darkening/brightening, and a crisp focus ring when pre-selected (`selected_yes == true`).
   - Render the popup with the exact compact card shape of the floating selection formatting toolbar (`crates/folio-ui/src/app/selection_toolbar.rs:284-302`):
     - `kit::elevated_popover_surface(p)` with `padding([5, 8])`, single horizontal row (`spacing(8)`, `align_y(Alignment::Center)`):
       - Short prompt text: `"Erase block and turn into Metadata?"` (or `"Erase N blocks and turn into Metadata?"` for multi-block selection) at `12.0 px` in `p.ink`.
       - `Yes` button: `kit::danger_primary_button("Yes", Message::ConfirmConvertToMetadata, state.selected_yes, p)`.
       - `No` button: `kit::subtle_button("No", Message::CancelConvertToMetadata, p)` (with focus ring when `!state.selected_yes`).
     - Anchor with `UnclampedPin::clamped` directly under the cursor (`px = (anchor_x - est_w * 0.5).max(8.0)`, `py = anchor_y + 10.0`, clamping within the window viewport).
   - Keyboard navigation while `ActiveOverlay::ConfirmConvertToMetadata` is open:
     - `Enter` confirms the highlighted choice (`Yes` by default, since `selected_yes` starts `true`).
     - `Left`, `Right`, or `Tab` toggles `selected_yes` between `Yes` and `No`.
     - `Escape` or clicking outside dismisses the popup with zero document changes.
4. On confirmation:
   - Execute `replace_blocks_with_metadata`, close the overlay, expand/focus the new `DocumentMetadata` card's Title field so the writer can start typing immediately, and keep undo intact.

#### Acceptance criteria

- `Metadata` appears under `Block Menu > Turn into` whenever the document does not already have a `DocumentMetadata` block, and is hidden when one already exists.
- Picking `Metadata` opens the compact pill/card confirmation popup directly under the cursor with `Yes` in red primary style (pre-selected) and `No` in muted style.
- Pressing `Enter` immediately (or clicking `Yes`) erases the targeted block and replaces it with a singleton `DocumentMetadata` block.
- Pressing `Escape` (or clicking `No` or outside) leaves the block untouched.
- `Ctrl+Z` after confirming restores the original block completely and preserves the singleton invariant.

---

### 6. Continue Dual Dialogue on Enter at the end of a dialogue row

#### Feedback

Pressing `Enter` at the end of a dialogue row inside a Dual Dialogue should continue that speaker's column in the Dual Dialogue instead of breaking out into an Action block.

#### Current code and root cause

- `DocumentBuffer::smart_enter_dialogue` (`crates/folio-core/src/document/script_edits.rs:123-143`) checks:
  `if text.len_bytes() == 0 || pos.offset >= text.len_bytes()`
  and inserts `BlockData::script(ScriptElementKind::Action, "")` at `block_idx + 1`.
- Dual Dialogue is represented by a flat adjacency pattern (`folio_typo::dual_dialogue_pair_at` in `crates/folio-typo/src/screenplay.rs:86-123`): a left speaker turn (`Character { dual: false }` + `Parenthetical | Dialogue` blocks) immediately followed by a right speaker turn (`Character { dual: true }` + `Parenthetical | Dialogue` blocks).
- Inserting `Action` after a `Dialogue` line in the left column puts an `Action` block between the left turn and the right `Character { dual: true }`, which breaks the Dual Dialogue pair. Inserting `Action` after a non-empty `Dialogue` line in the right column exits Dual Dialogue early instead of letting the speaker add a second paragraph or parenthetical.

#### Design

1. Move the pure Dual Dialogue pair detector into `folio-core` (for example `folio_core::dual_dialogue_pair_at(&self, block_idx: usize) -> Option<DualDialogueSpan>` returning `(left_range, right_range)`). Have `folio-typo::dual_dialogue_pair_at` delegate to it so both crates use one definition.
2. Update `DocumentBuffer::smart_enter_dialogue` (`crates/folio-core/src/document/script_edits.rs:123-143`) using `let dual_pair = self.dual_dialogue_pair_at(block_idx);`:
   - When `block_idx` is inside a Dual Dialogue pair (`Some(pair)`):
     - Non-empty `Dialogue` with cursor at the end (`pos.offset >= text.len_bytes()`): insert a fresh `BlockData::script(ScriptElementKind::Dialogue, "")` at `block_idx + 1` and move the cursor to `DocPos::new(block_idx + 1, 0)`. This continues the speaker's column, and pressing `Tab` on the new empty `Dialogue` block still cycles to `Parenthetical("()")`.
     - Mid-line cursor (`0 < pos.offset < text.len_bytes()`): keep `split_script_block` so the block splits into two `Dialogue` blocks inside the same column.
     - Empty `Dialogue` block (`text.len_bytes() == 0`) at the end of the right turn (`block_idx + 1 == pair.right_range.end`): replace that empty block in place with `ScriptElementKind::Action` and keep the cursor at `(block_idx, 0)` to exit Dual Dialogue cleanly.
     - Empty `Dialogue` block inside the left turn (or before another body block in the right turn): never insert an `Action` divider inside the pair. If the left turn has at least one other body block, remove the empty `Dialogue` block and move the cursor into the right turn. If it is the only body block in the left turn, leave it as `Dialogue` and move the cursor into the right turn so the pair stays valid.
   - When `block_idx` is outside Dual Dialogue (`None`): keep the existing behavior where end-of-line `Enter` inserts `Action` at `block_idx + 1`.
3. Verify `BlockSumTree` height attribution (`folio-typo/src/screenplay.rs:5-19`) updates automatically when a Dual Dialogue left or right column grows by one block.

#### Acceptance criteria

- Pressing `Enter` at the end of a non-empty `Dialogue` line in the left column of a Dual Dialogue inserts a new `Dialogue` block in the left column and keeps both columns paired side by side.
- Pressing `Enter` at the end of a non-empty `Dialogue` line in the right column of a Dual Dialogue inserts a new `Dialogue` block in the right column and keeps both columns paired side by side.
- Pressing `Enter` a second time on the new empty trailing `Dialogue` line in the right column exits cleanly to an `Action` block below the Dual Dialogue pair.
- Pressing `Enter` on an empty `Dialogue` line in the left column never breaks the Dual Dialogue pair by injecting an `Action` block between left and right turns.
- Single-column `Dialogue` keeps its existing `Enter` -> `Action` behavior.
- Undo/redo and `BlockSumTree` height invariants hold across all transitions.

---

### 7. Case-insensitive `cut ... to:` transition promotion

#### Feedback

Allow lowercase `"to:"` at the end of an `Action` block to turn it into a `Transition` on `Enter` when `"cut"` appears before it (for example `"cut to:"`, `"Cut to:"`, `"smash cut to:"`, `"match cut to:"`).

#### Current code and root cause

- `is_uppercase_transition` (`crates/folio-core/src/document/script.rs:126-132`), called by `DocumentBuffer::smart_enter_action` (`crates/folio-core/src/document/script_edits.rs:73`), checks:
  `trimmed.ends_with("TO:") && !trimmed.chars().any(char::is_lowercase)`.
- Any lowercase letter prevents transition promotion, so `"cut to:"` or `"smash cut to:"` remains an `Action` block.

#### Design

1. In `crates/folio-core/src/document/script.rs`, add `is_auto_transition(line: &str) -> bool` used by `smart_enter_action`:
   - Return `true` if `is_uppercase_transition(line)` is true (preserves `DISSOLVE TO:`, `FADE TO:`, `TIME CUT TO:`, etc.).
   - Also return `true` if:
     - `trimmed` ends with `"to:"` (ASCII case-insensitive), AND
     - the prefix before `"to:"` contains `"cut"` as a whole word (ASCII case-insensitive, bounded by start/end of prefix or non-alphanumeric characters).
   - Word-boundary checking prevents false positives on normal prose endings such as `"She pointed to:"`, `"He took a shortcut to:"`, or `"They executed to:"`, while matching `"cut to:"`, `"Cut to:"`, `"smash cut to:"`, `"match cut to:"`, `"jump cut to:"`, `"hard cut to:"`, and `"cut back to:"`.
   - Optionally guard against multi-sentence action paragraphs that happen to contain the word `"cut"` earlier and end with `"to:"` (for example `"He cut the rope and ran to:"`): cap the line length or require no sentence-ending punctuation (`.`, `!`, `?`) before `"to:"` and at most ~4 words before `"to:"`. Check with Jade's real usage (`"cut to:"`, `"smash cut to:"`, `"match cut to:"`, `"cut back to:"`, `"hard cut to:"` all have 1 to 3 words and no sentence punctuation).
2. On promotion in `smart_enter_action` (`crates/folio-core/src/document/script_edits.rs:73-91`):
   - Normalize the promoted `Transition` block's stored text to uppercase (`trimmed.to_uppercase()`) so stored Markdown, Fountain, `.folio` JSON, and PDF match the rendered uppercase display (matching how `match_scene_heading_prefix` uppercases `"int. "` to `"INT. "`).
   - Splice the promoted `Transition` (preserving `BlockId`) and a fresh `SceneHeading` at `block_idx + 1` in one undoable transaction, placing cursor at `DocPos::new(block_idx + 1, 0)`. `Ctrl+Z` restores the original lowercase `Action` text.

#### Acceptance criteria

- Pressing `Enter` at the end of `"cut to:"`, `"Cut to:"`, `"smash cut to:"`, `"match cut to:"`, `"jump cut to:"`, or `"cut back to:"` in an `Action` block converts it to `Transition` (uppercased) and inserts a `SceneHeading` below.
- Existing all-caps transitions (`DISSOLVE TO:`, `FADE TO:`, `MATCH CUT TO:`) keep promoting identically.
- Prose action sentences such as `"He took a shortcut to:"` or `"He cut the wire and walked over to:"` stay `Action` blocks.
- `Ctrl+Z` reverts the promotion and restores the exact original `Action` text.

---

### 8. Export-accurate PDF page-break guides on contiguous screenplay blocks

#### Feedback

Show visual guides on the canvas for where pages would fall in the exported PDF on contiguous runs of screenwriting blocks, automatically when those runs are detected.

#### Current code and root cause

- `SoftPageBreakTracker` (`crates/folio-ui/src/render_list/screenplay.rs:361-425`) only runs when `self.params.show_page_breaks` is manually enabled (`crates/folio-ui/src/render_list/mod.rs:469`), which defaults to `false`.
- `SoftPageBreakTracker` approximates page boundaries by dividing canvas `non_omitted_height` by `screenplay_page_body_height_px(frame_typo)`. That diverges from `crates/folio-typo/src/screenplay_pdf.rs` because the real PDF paginator enforces 10 CPI character wrapping on Letter/A4, 55 lines per page, strict keep-with-next on `SceneHeading`/`Shot`/`Character`/`Parenthetical`, Dual Dialogue column heights, and automatic `(MORE)`/`(CONT'D)` dialogue splits.

#### Design

Use one pagination engine for both PDF export and canvas guides (zero parallel paginators):

1. Refactor `crates/folio-typo/src/screenplay_pdf.rs` so `build_pagination_units` and `PdfPaginator` accept a block reader abstraction (working on both `&DocumentBuffer` and `&DocumentSnapshot`) and tag each `WrappedLine` / `PaginationUnit` with its source `block_idx: usize` and wrapped `line_idx_in_block: usize` / `line_count_in_block: usize`.
2. Add a pure function `compute_screenplay_page_breaks(doc: &DocumentSnapshot, opts: &ScreenplayPdfOptions) -> ScreenplayPageBreakMap` in `crates/folio-typo/src/screenplay_pdf.rs`:
   - Detect maximal contiguous runs of `BlockData::Script` blocks in `doc` (skipping `Omitted` script blocks within a run for line count without splitting the run, while non-script blocks such as prose `Text`, `Heading`, `Image`, or `Table` end the run).
   - Paginate each contiguous screenplay run with the exact `PdfPaginator` rules (`PageLayoutSpec`, keep-with-next, `(MORE)`/`(CONT'D)`, Dual Dialogue).
   - Record every page transition (`page_num >= 2`, meaning the start of exported page 2, 3, ...) as a `PageBreakAnchor { block_idx, line_fraction, page_num, run_start, run_end }`:
     - When a new page starts at the top of block `b`, `line_fraction = 0.0`.
     - When a long `Action` or `Dialogue` block splits mid-block at PDF line `k` of `m`, `line_fraction = k as f32 / m as f32` (so the guide lands accurately inside that block even if the canvas window is narrower or wider than 6 inches).
   - Also record total PDF body pages for each run so the status bar page counter (`crates/folio-ui/src/app/titlebar.rs:812-827`) can display the exact PDF page count instead of the canvas height estimate.
   - Note on single-page excerpts: a short contiguous screenplay run (under one PDF page) produces zero page-break anchors, so brief script quotes inside an essay stay clean automatically while multi-page screenplay runs automatically show exact PDF page breaks.
3. Off-UI-thread worker execution:
   - Run `compute_screenplay_page_breaks` off the UI thread (as a subscriber on `DocumentIndexHub` or a fast pass on an existing background worker) whenever `snap.script_block_count() > 0`.
   - Publish `Arc<ScreenplayPageBreakMap>` tagged with `(doc_id, doc_version, paper_size)` through `WorkerEvent`.
   - Cache the latest map on `OpenDocument` / `LiveTabModel` so the UI thread never scans the document.
4. Canvas rendering (`crates/folio-ui/src/render_list/mod.rs` and `screenplay.rs`):
   - Pass the active `Option<&ScreenplayPageBreakMap>` into `RenderListParams`.
   - When contiguous screenplay runs exist and the user has not explicitly turned guides off (`show_script_page_breaks` default `true`, respecting an explicit user hide toggle), binary-search `ScreenplayPageBreakMap` for anchors inside the visible block range in `O(log P + visible_breaks)`.
   - Draw the subtle horizontal hairline and `"Page N"` label at each anchor:
     - `line_fraction == 0.0`: draw in the top gap above `block_idx` (`block_y + top_gap_px * 0.5`).
     - `line_fraction > 0.0`: draw at the corresponding canvas line gap inside `block_idx` (`block_y + top_gap_px + mapped_line_y`).
   - Non-screenplay blocks never receive screenplay guides automatically (manual `show_page_breaks` for pure prose remains optional).

#### Acceptance criteria

- Opening or writing a multi-page contiguous screenplay automatically displays subtle page-break guides with `"Page 2"`, `"Page 3"`, etc., with no manual toggle required.
- A differential test verifies that for every pure screenplay (including keep-with-next scene headings, dialogue splits with `(MORE)`/`(CONT'D)`, Dual Dialogue, and omitted blocks), every canvas guide matches the exact block/line where `export_screenplay_pdf` begins each new PDF page.
- In a hybrid document containing prose and a multi-page contiguous screenplay section, guides appear only on the contiguous screenplay section.
- Status bar page count matches the exported PDF body page count.
- Pagination never runs synchronously on the UI thread, preserving `O(log B + viewport_blocks)` frame time on 200,000-word manuscripts.

---

### 9. Embed bundled Courier Prime fonts in exported screenplay PDFs

#### Feedback

Courier Prime renders too thin in exported screenplay PDFs.

#### Current code and root cause

- `encode_pdf_1_4` (`crates/folio-typo/src/screenplay_pdf.rs:1226-1239`) emits four unembedded PDF Standard-14 Type 1 font objects (`/Courier`, `/Courier-Bold`, `/Courier-Oblique`, `/Courier-BoldOblique`).
- PDF viewers substitute their local Courier fallback (often Courier New or Nimbus Mono), which has much thinner stems than Courier Prime.
- Folio already bundles `pkgs.courier-prime` (`flake.nix:73`) and loads its `.ttf` files into `FontLibrary::faces` (`crates/folio-typo/src/fonts.rs:260-263`).

#### Design

1. Expose bundled Courier Prime TTF bytes from `FontLibrary` (`crates/folio-typo/src/fonts.rs`):
   - Add a `CourierPrimePdfFonts` struct holding optional `Arc<Vec<u8>>` for `regular`, `bold`, `italic`, and `bold_italic`.
   - Identify the four Courier Prime static TTF faces while loading `FontLibrary` (matching family `"Courier Prime"` plus weight/italic metadata via `skrifa` or filename, since `skrifa = "0.50"` is already in `crates/folio-typo/Cargo.toml`).
2. Extend `ScreenplayPdfOptions` or add `export_screenplay_pdf_with_fonts(doc, opts, fonts: Option<&CourierPrimePdfFonts>)` in `crates/folio-typo/src/screenplay_pdf.rs` (keeping `export_screenplay_pdf` loading/accepting fonts cleanly, and passing `self.fonts.courier_prime_pdf_fonts()` from `crates/folio-ui/src/app/doc_export.rs:71-73`).
3. Embed each used Courier Prime TTF face in `encode_pdf_1_4`:
   - Parse true font metrics (`units_per_em`, `ascent`, `descent`, `cap_height`, `italic_angle`, `bbox`, and fixed monospace advance scaled to 1000-unit PDF glyph space = `600`) from the TTF bytes with `skrifa`.
   - Compress each used TTF byte stream with workspace `flate2` (`ZlibEncoder` -> `/Filter /FlateDecode`, `/Length1 <raw_len>`) into a `/FontFile2` stream object.
   - Emit a `/Type /Font /Subtype /TrueType` object with `/BaseFont /CourierPrime` (and `-Bold`, `-Italic`, `-BoldItalic`), `/FirstChar 32 /LastChar 255 /Widths [600 600 ...]`, `/Encoding /WinAnsiEncoding`, and `/FontDescriptor` pointing to `/FontFile2`.
   - Only embed the style variants actually used in the exported PDF (typically Regular + Bold, keeping file size compact around 70 to 120 KB), and fall back to Standard-14 `/Courier*` only when no TTF bytes are provided in a minimal unit test.
   - Verify copy-paste text extraction, smart quotes / dashes in WinAnsiEncoding, and exact 10 CPI horizontal alignment (`600 / 1000 * 12 pt = 7.2 pt/char`).

#### Acceptance criteria

- Exported screenplay PDFs embed `CourierPrime` (and bold/italic/bold-italic when used) as TrueType `/FontFile2` streams.
- `pdffonts` reports `CourierPrime` with `emb: yes` (no unembedded `/Courier` substitution when bundled fonts are present).
- Rendered PDF pages match the visual weight of Folio's canvas Courier Prime and Fade In's Courier Prime PDF exports, with exact 10 CPI wrapping and working text selection/copy-paste.
- PDF cross-reference (`xref`) offsets and object numbers remain valid and verified by automated PDF parser/inspector checks.

---

### 10. Render `N.` page numbers on all PDF body pages except the title page

#### Feedback

Exported screenplay PDFs are missing `"N."` formatted page numbers on all pages except the title page, compared to Fade In PDF exports.

#### Current code and root cause

- `encode_pdf_1_4` (`crates/folio-typo/src/screenplay_pdf.rs:1194-1200`) builds page streams as:
  - Title page: `render_page_stream(spec, tp_cmds, None)` (no page number).
  - Body pages: `let header_num = (body_idx >= 1).then_some(body_idx + 1);`
- Because `body_idx >= 1` skips `body_idx == 0`, body page 1 never receives `"1."`. On single-page scripts no page number appears anywhere, and on multi-page scripts body page 1 lacks `"1."` when compared against Fade In exports that number every body page after the title page.

#### Design

1. In `encode_pdf_1_4` (`crates/folio-typo/src/screenplay_pdf.rs:1197-1200`), emit `let header_num = Some(body_idx + 1);` for every body page (so body page 1 gets `"1."`, body page 2 gets `"2."`, and so on), while keeping `None` on the title page (`title_page`).
2. Keep `render_page_stream` (`screenplay_pdf.rs:1130-1140`) drawing `{num}.` right-aligned at `(spec.right_edge_x, spec.header_y())` in `/F1 12 Tf` (embedded Courier Prime Regular from Item 9).
3. Double-check `header_y()` (`spec.height_pt - 36.0`, i.e., `0.5 in` below top edge on US Letter and A4) and right alignment (`1.0 in` from right edge) by visually comparing a rendered Folio PDF export against a rendered Fade In 5 PDF export.
4. Update existing `screenplay_pdf` tests that previously asserted page 1 had no `"1."` header to assert:
   - Title page has no page number.
   - Body pages `1..=N` all render `"1."`, `"2."`, ..., `"N."` in the top-right header.

#### Acceptance criteria

- Exported screenplay PDFs omit page numbers on the title page.
- Every body page starting with page 1 renders its `"N."` page number (`1.`, `2.`, `3.`, ...) in the top-right header in 12 pt Courier Prime.
- Visual inspection of rendered PDF pages confirms headers sit cleanly inside printable margins with zero overlap against body lines.

## Sequencing and dependencies

Most items are independent and can proceed in parallel.

| Cluster | Items | Sequencing notes |
|---|---|---|
| PDF export and pagination | 9, 10, 8 | Complete Items 9 and 10 inside `crates/folio-typo/src/screenplay_pdf.rs` first. Item 8 builds on the shared `PdfPaginator` refactor in the same file, so ordering Item 8 after Item 9 avoids merge conflicts. |
| Screenwriting editing and interchange | 3, 6, 7 | All three are independent of the PDF cluster. Item 6 and Item 7 both edit `crates/folio-core/src/document/script_edits.rs`, while Item 3 is isolated to `script_io/fadein.rs` and file menus. |
| General editor UX and performance | 1, 2, 4, 5 | All four are independent of screenplay-only logic and safe to run in parallel. Items 4 and 5 both touch block picker and menu paths in `update_actions.rs` and `overlays.rs`. |
