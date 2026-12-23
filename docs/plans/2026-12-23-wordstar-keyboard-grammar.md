# WordStar keyboard grammar, optical motion feedback, and unified block controls

## 1. Purpose and conceptual model

Folio edits long-form prose up to 14,000,000 words and 650,000 blocks. Keyboard-driven editors such as Vim and Emacs let writers select text objects and act on them without touching the mouse, but they require memorizing opaque chords with no spatial feedback. Video-game weapon wheels solve discoverability with a radial menu held under a single modifier key, yet a traditional wheel centered on the caret hides the exact words the writer must read.

This design combines both ideas into one coherent keyboard-and-motion model for Folio:

1. Holding `Ctrl` acts as a momentary grammar layer. Pressing a key within 180 ms executes the chord with zero overlay chrome so fast typists never see a flash. Holding `Ctrl` past 180 ms opens a perimeter-framed command map around the active block or selected block group.
2. Neighboring blocks ease smoothly out of the way to open upper and lower pockets for the command rails. The active block stays unobstructed, and surrounding prose stays readable behind a light paper veil.
3. The two hands divide the grammar by role, with full support for two-fisted keyboard-and-mouse editing:
   - The left hand owns motion and selection on the WordStar diamond (`W E R / A S D F / Z X C`).
   - Holding `Shift` promotes any left-hand motion into a selection command (creating a new selection or extending the existing selection). Motions therefore produce the objects of the grammar.
   - The right hand owns verbs on the bottom Action Deck, either by keyboard chord or by mouse click. Every action button inside each unified rail background highlights individually on pointer hover and fires on left click while `Ctrl` stays held, so a writer can keep the left hand on the diamond for motion/selection and the right hand on the mouse for direct jumps and one-click actions. Selection-only verbs appear only while text or blocks are selected. Edit/history verbs and adaptive block verbs stay visible at all times.
4. Every motion, selection change, action, and block drag communicates directly on the document canvas through one unified optical motion pipeline (`CanvasMotionParams`) that runs in `O(viewport)` without mutating layout heights or scroll positions.
5. Every block-type entry point (`+` Insert bar, left gripper `Turn into`, inline `/`, and `Ctrl+/`) routes through one non-fullscreen block selector with icons, a 2-column grid with grouped dropdowns, and live fuzzy search.

## 2. Systems diagram: boundaries, stocks, flows, and payloads

The design introduces zero parallel stores and zero parallel UI pickers. Every new behavior feeds an existing Folio boundary or extends a single shared optical primitive.

```mermaid
flowchart LR
    subgraph Input["Input boundary (GlobalShortcutLayer + DocumentWidget)"]
        Kbd["Key events + Ctrl/Shift state"]
        Ptr["Pointer events (drag gripper + rail hover/click)"]
    end

    subgraph Keymap["Keymap and Grammar boundary (folio-core + folio-ui)"]
        WS["WordStarGrammarState\n(stock: ctrl_held, dwell_armed,\nlast_fired, ring_mode)"]
        Cmd["Typed GrammarCommand\n(Motion | Select | Format |\nEdit | BlockOp | OpenConvertPicker)"]
    end

    subgraph DocBoundary["Authoritative document boundary (folio-core)"]
        Doc["SharedDocument / DocumentBuffer\n(stock: BlockSumTree, undo stack)"]
        Tab["LiveTabModel\n(stock: EditorSession, selected_blocks,\nrest block geometry)"]
    end

    subgraph OverlayBoundary["Single overlay boundary (folio-ui/app)"]
        Overlay["ActiveOverlay enum\n(stock: sole open popup/modal)"]
        Picker["BlockTypeSelector\n(authority: block_picker.rs +\nview_block_selector)"]
    end

    subgraph MotionBoundary["Optical motion boundary (folio-ui/motion.rs)"]
        Clock["MotionClock\n(stock: tweens, BlockPartingState,\nCanvasRangeFlash list, DragGhostState)"]
        Params["CanvasMotionParams payload\n(read-only per frame)"]
    end

    subgraph RenderBoundary["Viewport renderer (folio-ui/render_list)"]
        Frame["build_document_frame\n(O(viewport) quads +\nsubpixel resolve_glyph_bg)"]
        Rails["GrammarOverlayWidget\n(light veil + 4 perimeter rails)"]
    end

    Kbd -->|"Ctrl/Shift + key"| WS
    WS -->|"GrammarCommand"| Doc
    WS -->|"GrammarCommand"| Tab
    WS -->|"OpenConvertPicker"| Overlay
    WS -->|"rail reveal + delta/action flash"| Clock

    Ptr -->|"rail button hover/click"| WS
    Ptr -->|"rest-geometry hit test"| Tab
    Ptr -->|"ActiveDrag::Block + drop_idx"| Clock
    Ptr -->|"commit move_blocks"| Doc

    Overlay -->|"Insert / Convert / Slash"| Picker
    Picker -->|"BlockType choice"| Doc

    Doc -->|"DocumentSnapshot"| Frame
    Tab -->|"FrameCursorState + selected_blocks"| Frame
    Clock -->|"CanvasMotionParams"| Params
    Params --> Frame
    WS -->|"dwell progress + active verbs"| Rails
    Clock -->|"reveal / sel_row tweens"| Rails
```

### Ownership table

| Boundary | Authoritative stock or decision | Allowed writers | Invariant |
|---|---|---|---|
| `SharedDocument` (`folio-core`) | Block tree, block heights, text, undo/redo history | `SharedDocument::edit` only | Optical animations never mutate `BlockSumTree` heights or document versions. |
| `LiveTabModel` (`folio-ui`) | `EditorSession` (cursor, mark), `selected_blocks`, `scroll_y` | Editor commands, grammar verbs, drag commit | Whole-block selection (`selected_blocks`) and inline selection (`session.selection()`) follow the exact promotion/demotion rule in Section 4. |
| `WordStarGrammarState` (`folio-ui`) | `Ctrl` hold timer (`180 ms`), `Shift` state, `ring_mode`, `last_fired` pulse | Keyboard modifier and chord handlers in `FolioApp` | Zero idle subscriptions when `Ctrl` is released and all `MotionClock` tweens settle. |
| `MotionClock` (`folio-ui/src/motion.rs`) | All active `Tween`s, `BlockPartingState`, `CanvasRangeFlash` queue, `CaretGlide`, `DragGhostState` | Single-owner triggers from `FolioApp` (`motion_ops.rs`) | `has_active() == false` stops `iced::window::frames()` so idle CPU stays `0.0%`. |
| `ActiveOverlay` + `block_picker.rs` | Single mutually exclusive popup, plus block-type grid, dropdown groups, and fuzzy ranking | `FolioApp::open_overlay` and `block_edit_ops.rs` | At most one overlay is open. All 4 block-picker entry points use `view_block_selector`. |
| `build_document_frame` (`render_list`) | Viewport quads, `VisibleBlockRect`s, LCD glyph background colors | Read-only pure pass per frame | Strictly `O(viewport)`. Applies `BlockPartingMotion` offsets visually while preserving rest coordinates for drag hit-testing. |

## 3. Interaction state machine

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> CtrlArmed: Ctrl pressed (start 180 ms dwell timer)
    CtrlArmed --> Idle: Ctrl released (< 180 ms, zero chrome shown)
    CtrlArmed --> CtrlArmed: Chord pressed (< 180 ms)\nExecute + optical canvas feedback
    CtrlArmed --> MapRevealed: 180 ms dwell elapsed\n(or Ctrl held after chord)

    state MapRevealed {
        [*] --> MotionMode
        MotionMode --> SelectMode: Shift pressed
        SelectMode --> MotionMode: Shift released

        MotionMode --> MotionMode: Left-hand motion key\n(clear selection, glide + motion delta)
        SelectMode --> SelectMode: Left-hand motion key\n(create/extend selection + yellow->blue flash)

        MotionMode --> ActionFired: Right-hand edit/block verb\n(or selection verb if selection exists)
        SelectMode --> ActionFired: Right-hand verb\n(works with Shift still held)
        ActionFired --> MotionMode: Yellow action area flash
    }

    MapRevealed --> Idle: Ctrl released or Esc\n(ease rails out, close parting pockets)
    MapRevealed --> ConvertPickerOpen: Ctrl+/ pressed\n(open unified BlockTypeSelector)
    ConvertPickerOpen --> Idle: Pick type or Esc\n(yellow flash on converted block(s))
```

## 4. Two-handed keyboard grammar and keymap specification

### 4.1 Integration with Folio keymap modes

Folio's pure keymap rule (`#10`) keeps `KeymapMode::Cua` and `KeymapMode::Emacs` free of hybrid conflicts. This design adds a third explicit mode:

- `KeymapMode::WordStar` (selectable in `Settings -> Writing -> Keymap` alongside `CUA` and `Emacs`).
- `CUA` and `Emacs` keep their existing bindings untouched. They still receive all shared improvements from this design: the unified block-type picker popup, the drag-and-drop block ghost with eased parting, and the optical motion/selection/action highlight rules.

Inside `KeymapMode::WordStar`, modifiers follow one strict Linux-friendly separation:

- `Ctrl` owns all text editing and grammar commands (motion, selection, formatting, edit/history, and block operations).
- `Alt` owns all application-level commands (Command Palette, Save, Save As, Workbench toggle, Search, Unicode picker, Quit, tab/file actions).
- `Super` is never claimed by Folio so the window manager keeps every `Super` binding.

| Global command | CUA | Emacs | WordStar (`Alt` = app, `Ctrl` = text) |
|---|---|---|---|
| Command Palette | `Ctrl+Shift+P` | `Alt+X` | `Alt+Shift+P` (and `Alt+X`) |
| Save / Save As | `Ctrl+S` / `Ctrl+Shift+S` | `C-x C-s` / `Ctrl+Shift+S` | `Alt+S` / `Alt+Shift+S` |
| Toggle Workbench | `Ctrl+Shift+B` | `Super+Shift+B` / `C-c w` | `Alt+Shift+B` |
| Find / Search panel | `Ctrl+F` | `C-s` / `C-r` | `Alt+F` |
| Unicode and Emoji picker | `Ctrl+.` | `Ctrl+.` / `C-x 8` | `Alt+.` |
| Quit Folio | `Ctrl+Q` | `Ctrl+Q` | `Alt+Q` |

### 4.2 Left hand: motion and selection diamond

The left hand stays on home row and controls both unit size and direction.

| Key | Ring | `Ctrl` (Pure motion, Yellow) | `Ctrl+Shift` (Select / Extend, Blue) |
|---|---|---|---|
| `E` | Minimal | Up 1 wrapped visual line | Select / extend up 1 wrapped visual line |
| `X` | Minimal | Down 1 wrapped visual line | Select / extend down 1 wrapped visual line |
| `S` | Minimal | Left 1 character | Select / extend left 1 character |
| `D` | Minimal | Right 1 character | Select / extend right 1 character |
| `A` | Extended | Previous word | Select / extend previous word |
| `F` | Extended | Next word | Select / extend next word |
| `W` | Extended | Previous sentence (skipping `Dr.`, `e.g.`, `Fig.`) | Select / extend previous sentence |
| `Z` | Extended | Next sentence (stops at end of final sentence inside active block when selecting) | Select / extend next sentence |
| `R` | Extended | Previous block start | Select / extend whole block upward |
| `C` | Extended | Next block start | Select / extend whole block downward |

Settings expose a toggle between **Minimal (`E S D X`)** and **Extended (`W E R / A S D F / Z X C`, default)** so new users can start with four keys and enable words, sentences, and blocks when ready.

### 4.3 Selection promotion, demotion, and whole-block rules

One clear rule governs how inline selections (`EditorSession::selection()`) and whole-block selections (`LiveTabModel::selected_blocks`) interact:

1. **Blockwise selection clears partial inline selection:** Pressing `Ctrl+Shift+R` or `Ctrl+Shift+C` when only part of a block is selected clears the partial inline selection first and enters whole-block selection anchored at the current block.
2. **Full-coverage auto-promotion:** After any inline `Ctrl+Shift` motion, if the selection covers every byte of one or more blocks (`start.offset == 0` and `end.offset == block_text_len(end.block)` for every covered block), those blocks automatically populate `tab.selected_blocks`.
3. **Partial-coverage auto-demotion:** If a subsequent `Ctrl+Shift` motion shrinks the selection so it no longer covers complete blocks, `tab.selected_blocks` clears automatically and the selection stays an inline range.
4. **Pure motion collapses selection:** Pressing any left-hand motion without `Shift` clears both `session.mark` and `tab.selected_blocks`, then moves the caret.

### 4.4 Right hand: three tiers of direct verbs

Every right-hand verb fires on the exact same `Ctrl` layer. Holding `Shift` does not block right-hand verbs, so a writer can hold `Ctrl+Shift`, tap `Z` to select a sentence, and tap `B` to bold it without lifting `Shift`.

| Tier | Visibility | Key | Display in Action Deck | Behavior |
|---|---|---|---|---|
| **Selection verbs** (Blue) | Shown only when inline text or whole block(s) are selected | `B` | Bold icon (`B`) + keycap | Toggle Markdown bold (smart whitespace-preserving wrap) |
| | | `I` | Italic icon (`I`) + keycap | Toggle Markdown italic |
| | | `U` | Underline icon (`U` with bar) + keycap | Toggle underline (`<u>...</u>`) |
| | | `H` | Strikethrough icon (`S` with bar) + keycap | Toggle strikethrough (`~~...~~`) |
| | | `K` | Link icon (`icons::LINK_SVG`) + keycap | Open Folio's inline `SelectionLinkEditor` on the selection |
| | | `Y` | `Copy` + keycap | Copy inline selection or serialized Markdown of selected block(s) |
| | | `Backspace` | `Cut` / `Del Blk` / `Del N` + keycap | Cut inline selection to clipboard, or delete selected block(s) |
| **Always-on edit verbs** (Neutral/Teal) | Always shown | `P` | `Paste` + keycap | Paste clipboard at caret or replace selection |
| | | `,` | `Undo` + keycap | Undo last document edit |
| | | `.` | `Redo` + keycap | Redo last undone edit |
| **Always-on adaptive block verbs** (Neutral/Teal) | Always shown, with labels that adapt to `selected_blocks.len()` | `O` | `↑ Blk` / `↑ N Blks` + keycap | Move active block or selected block group up by 1 slot |
| | | `L` | `↓ Blk` / `↓ N Blks` + keycap | Move active block or selected block group down by 1 slot |
| | | `J` | `Dup` / `Dup N` + keycap | Duplicate active block or selected block group below |
| | | `/` | `Type…` / `Type (N)…` + keycap | Open the unified `BlockTypeSelector` popup for the active block or selected block group |

Inline formatting verbs (`B`, `I`, `U`, `H`) call Folio's existing `DocumentBuffer::toggle_inline_format` (preserving leading and trailing whitespace cleanly) and query `DocumentBuffer::active_inline_formats` so each icon illuminates when that format is already active on the selection. Link (`K`) opens Folio's existing `SelectionFormatAction::OpenLinkEditor`.

### 4.5 Two-fisted mouse interaction on the rails

Every action button on the Action Deck (both Selection Verbs and Always-On Edit/Block Verbs) is directly clickable with the mouse while `Ctrl` is held:

1. **Per-button hover inside unified rail surfaces:** The outer rail stays one calm unified background container (no grid of heavy boxed cards). Moving the mouse over any individual action button draws a crisp pill hover fill directly inside that shared rail background and switches the pointer cursor to `Interaction::Pointer`.
2. **Focus and selection preservation:** Clicking a rail button dispatches the exact same `GrammarCommand` as pressing its right-hand key, preserves editor keyboard focus (except when opening `SelectionLinkEditor` or `BlockTypePopover`), and keeps the `Ctrl` grammar layer active while `Ctrl` remains held.
3. **Click-through outside rails:** Clicking on the unobstructed document canvas outside the rails still moves the caret or starts a normal selection, letting a writer jump with the right hand on the mouse while keeping the left hand on `Ctrl` / `Ctrl+Shift` + `W E R / A S D F / Z X C`.

## 5. Visual language: perimeter rails, lighter paper veil, color semantics, and icons

### 5.1 Four perimeter rails and lighter paper veil

When `Ctrl` dwells past `180 ms`, Folio draws four compact unified rails anchored outside the active block's bounding frame (clamped inside the viewport when a block is taller than the screen):

- **Top rail:** `W` (Prev Sent), `E` (Up Line), `R` (Prev Block).
- **Left rail:** `A` (Prev Word), `S` (Left Char).
- **Right rail:** `D` (Right Char), `F` (Next Word).
- **Bottom rail (two stacked strips):**
  - Lower motion strip: `Z` (Next Sent), `X` (Down Line), `C` (Next Block).
  - Action Deck strip: Selection verbs row (eases open when a selection exists) above the always-on Edit + Block verbs row.

Because `BlockPartingMotion` gently parts neighboring blocks upward (`48 px`) and downward (`92 px` without selection, `130 px` with selection), the rails rest in real white space rather than over neighboring text. The paper veil therefore drops from `0.58` opacity to a **light `0.24` opacity wash** (`paper` color tinted at `24%` alpha on light themes, `28%` on dark/OLED themes) outside the active block's clear cutout. Surrounding paragraphs remain clearly readable while the active block still pops cleanly into focus.

### 5.2 Color semantics aligned with Folio's selection color

Folio renders text selections in blue (`palette.selection` background and `palette.accent` controls on Paper Light, Dark Ink, and OLED Black, with a warm accent on Warm Sepia). Every semantic accent in the grammar aligns directly with that convention:

| Semantic role | Hue | Applied to |
|---|---|---|
| **Selection (create, extend, act)** | **Blue** (`palette.accent` / `palette.selection`) | Left-hand diamond rails when `Shift` is held, active selection background on canvas, right-hand Selection Verbs (`B`, `I`, `U`, Strike, `K`, `Y`, `Backspace`), and the block drag drop-indicator line. |
| **Pure motion** | **Yellow / Amber** (theme-adaptive warm gold, WCAG AA `>= 4.5:1` ink contrast) | Left-hand diamond rails when `Shift` is NOT held, plus faint motion-delta highlight trails for motions `> 1 char`. |
| **Change flash (delta and mutation)** | **Yellow / Amber** | Selection-delta flash (`> 1 char`) that crossfades into blue `palette.selection`, plus action-change flash over every modified selection or block(s). |
| **Always-on structural / edit verbs** | **Quiet Teal / Muted Slate** | Static edit/history verbs (`P`, `,`, `.`) and adaptive block verbs (`O`, `L`, `J`, `/`) so they never visually collide with yellow motions or blue selection verbs. |

### 5.3 Compact keycap + icon formatting pills

Inside the Selection Verbs strip of the Action Deck, the five inline formatting commands pair a small monospace keycap with a compact icon matching Folio's `selection_toolbar.rs` and `icons.rs` instead of spelled-out text names (`[B] B`, `[I] I`, `[U] U`, `[H] S`, `[K] Link icon`). This keeps every button compact (~44 px wide), scans quickly like a formatting bar, and teaches each shortcut on dwell:

- **Bold (`B`):** bold typographic `B` (`kit::ui_font_bold()`)
- **Italic (`I`):** italic typographic `I` (`kit::ui_font_italic()`)
- **Underline (`U`):** `U` with a crisp `1 px` baseline bar
- **Strikethrough (`H`):** `S` with a crisp `1 px` mid-height strike bar (added to `selection_toolbar.rs` as well so both bars share one icon helper)
- **Link (`K`):** `icons::LINK_SVG` (already bundled in `crates/folio-ui/src/icons.rs`)

Clipboard (`Copy`, `Cut` / `Del N`), edit (`Paste`, `Undo`, `Redo`), and adaptive block verbs (`↑ Blk` / `↑ N Blks`, `↓ Blk` / `↓ N Blks`, `Dup` / `Dup N`, `Type…` / `Type (N)…`) keep short text labels because dynamic counts and block directions scan faster as words.

## 6. Formalized optical motion and feedback grammar

All canvas animations run through Folio's existing single-owner `MotionClock` (`crates/folio-ui/src/motion.rs`) and flow into `build_document_frame` as a read-only `CanvasMotionParams` snapshot. Every animation respects `settings.writing.reduce_motion` (snapping spatial glides while keeping gentle non-spatial opacity crossfades) and `instant_mode` (used by headless tests).

### 6.1 Summary of the five optical rules

| Event | Threshold | Cursor glide | Highlight / block animation |
|---|---|---|---|
| **Single-character motion** | `delta_chars <= 1` on same visual line | Standard `65 ms` caret glide (`CARET_GLIDE_MS`) | None |
| **Multi-character motion** | `delta_chars > 1` or vertical line/block step | Exaggerated `145 ms` caret glide (`CARET_GLIDE_MACRO_MS`) with raised snap distance (`640 px`) and subtle caret motion tail | Faint yellow **motion-delta highlight** across the exact traversed range `(old_pos..new_pos)` fading out over `220 ms` (`alpha 0.20 -> 0.0`) |
| **Single-character selection** | `delta_chars <= 1` on same visual line | Standard `65 ms` caret glide | Immediate blue `palette.selection` fill |
| **Multi-character selection or extension** | `delta_chars > 1` or vertical/block extension | Exaggerated `145 ms` caret glide (`CARET_GLIDE_MACRO_MS`) | Bright yellow **selection-delta flash** over the newly added span `(prev_edge..new_edge)` (or newly added whole block(s)) that **crossfades directly into `palette.selection` (blue)** over `280 ms` |
| **Any action / mutation** | Any inline format, link, copy, cut, paste, undo, redo, block move, duplicate, or type conversion | Caret glides to resting position, and `O`/`L` block moves add a `155 ms` vertical slide (`focus_offset_y`) | Warm yellow **action-change flash** over the exact changed region (modified inline selection range OR affected whole block(s)) fading smoothly to resting surface over `320 ms` |

### 6.2 One unified range-flash primitive (`CanvasRangeFlash`)

Instead of maintaining separate rendering branches for motion trails, selection deltas, and action confirmations, `CanvasMotionParams` carries a small fixed list (at most 4 concurrent active flashes) of one typed primitive:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashScope {
    InlineRange {
        block_idx: usize,
        start_byte: usize,
        end_byte: usize,
    },
    WholeBlocks {
        first_block: usize,
        last_block: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashKind {
    /// Faint yellow wash over traversed motion delta that fades to transparent.
    MotionDelta,
    /// Yellow highlight over newly added selection delta that crossfades into `palette.selection`.
    SelectionDeltaCrossfade,
    /// Yellow confirmation wash over mutated selection or whole block(s) that fades to resting bg.
    ActionChange,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasRangeFlash {
    pub scope: FlashScope,
    pub kind: FlashKind,
    /// Remaining intensity (`1.0` at trigger, easing smoothly to `0.0`).
    pub progress: f32,
}
```

#### Pixel-perfect LCD subpixel compositing

In `crates/folio-ui/src/render_list/prose.rs`, LCD subpixel glyphs blend against the opaque background color returned by `resolve_glyph_bg`. Passing `CanvasRangeFlash` into BOTH the background quad pass AND `resolve_glyph_bg` guarantees zero subpixel color fringes:

- For `SelectionDeltaCrossfade`: both the quad and `resolve_glyph_bg` compute `lerp_rgba(palette.selection, flash_yellow, progress)`. At `progress = 1.0`, the delta is solid warm yellow. As `progress` decays to `0.0`, it becomes exact `palette.selection` blue with zero alpha stacking.
- For `MotionDelta`: `lerp_rgba(base_bg, flash_yellow, 0.20 * progress)`.
- For `ActionChange`: `lerp_rgba(resting_bg, flash_yellow, 0.48 * progress)`, where `resting_bg` is `palette.selection` if the range remains selected and `base_bg` otherwise.

Multi-block inline motions or selections (for example `Ctrl+Shift+C` or jumping across two blocks) emit one `WholeBlocks` flash for full blocks or per-block `InlineRange` entries clamped to visible blocks in `O(viewport)`.

### 6.3 Exact delta calculation rules

To avoid case fixes or heuristics (Rule 1 and Rule 2), delta spans derive purely from `(before_cursor, before_selection, after_cursor, after_selection)` captured around every command:

1. **Motion delta (`after_selection.is_none()`):** Compare `before_cursor` and `after_cursor`. Compute character distance when in the same block (`text[min..max].chars().count()`), or treat cross-block moves as `> 1 char`. If `> 1 char` or `before_caret_rect.y != after_caret_rect.y`, trigger exaggerated `145 ms` caret glide and emit `FlashKind::MotionDelta` over `min(before, after)..max(before, after)`.
2. **Selection delta (`after_selection.is_some()`):** Compute the set difference `added = after_selection \ before_selection` (and `added_blocks = after_selected_blocks \ before_selected_blocks`). If `added` covers `> 1 char`, crosses a visual line, or adds one or more whole blocks, trigger exaggerated `145 ms` caret glide and emit `FlashKind::SelectionDeltaCrossfade` over `added` (or `FlashScope::WholeBlocks` for `added_blocks`). Shrinking a selection (`after_selection ⊂ before_selection`) does not flash the remaining selection yellow.
3. **Action change area:** Every action returns its affected `FlashScope`:
   - Inline format, link, cut/paste, copy: `FlashScope::InlineRange` of the resulting selection or pasted range. For cut, emit a subtle caret-block gutter/line pulse because the cut text is gone.
   - Block move (`O`/`L`), duplicate (`J`), convert (`/`), drag-and-drop release: `FlashScope::WholeBlocks` covering the destination block range.
   - Undo / Redo: `FlashScope::WholeBlocks` covering the dirty block range reported by `DocumentBuffer` (or inline range when within one block).

## 7. Block drag-and-drop ghost and unified block parting

### 7.1 One conceptual model for command-rail parting and drag parting

Both command-rail pockets (`Ctrl` dwell) and drag-and-drop insertion pockets solve the exact same problem: smoothly part visible blocks vertically to open temporary visual space without mutating `DocumentBuffer` heights or scroll offsets.

We generalize `BlockPartingMotion` into one `O(viewport)` layout-offset model with at most a tiny bounded number of active gaps:

```rust
/// One smoothly easing vertical gap inserted before `before_block`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EasingBlockGap {
    pub before_block: usize,
    /// Signed shift applied to blocks `>= before_block` (`> 0.0` opens a pocket, `< 0.0` closes a vacated slot).
    pub delta_px: f32,
}

/// Optional translucent ghost preview of dragged block(s) rendered inside an open drag pocket.
#[derive(Debug, Clone, PartialEq)]
pub struct DragGhostSpec {
    /// Block indices being dragged (sorted, non-empty).
    pub source_blocks: Vec<usize>,
    /// Target gap index where the ghost sits directly below `drop_indicator.y`.
    pub drop_idx: usize,
    /// Full combined visual height of all dragged blocks in logical pixels.
    pub ghost_height_px: f32,
    /// Opacity multiplier (`0.0..=1.0`, resting at `0.58` while dragging).
    pub opacity: f32,
}
```

#### How drag-and-drop parting works step by step

1. **Drag start (`drag.moved` flips to `true`):**
   - `MotionClock` records the dragged `source_blocks` and starts an ease-out tween (`150 ms`) collapsing their vacated slot(s) smoothly from `0` to `-source_height_px` (while fading their in-place originals to `0.0`). Neighboring blocks close up smoothly behind the lifted block(s).
   - Simultaneously, an opening gap at `drop_idx` eases smoothly from `0` to `+ghost_height_px`, pushing blocks `>= drop_idx` downward to make room directly below the blue `drop_indicator` line.
2. **Hovering across gaps (`BlockDragMove`):**
   - When `drop_idx` changes from `A` to `B`, gap `A` retargets smoothly back to `0.0` (`140 ms`, closing cleanly behind the ghost) while gap `B` eases open to `+ghost_height_px` (`150 ms`).
   - Invalid drop gaps (such as dropping inside a transclusion span, where `drop_indicator.invalid == true`) do NOT open a pocket or draw a ghost. They keep Folio's existing dashed red invalid-drop line.
3. **Rendering the ghost (`build_document_frame`):**
   - Directly below the existing blue `3 px` `drop_indicator` line (`y = drop_y + 4.0`), `render_list` renders every dragged block at its full natural height inside the open pocket using the exact same block renderer / `UiBlockCache` quads, shifted downward sequentially from `(margin_x, drop_y + 4.0)` with `fg_color.a *= ghost.opacity` (`0.58`) inside a subtle translucent paper card with a `1 px` blue-tinted hairline border (`accent` at `0.38` alpha).
   - The viewport visible-block culling loop expands its lookahead range by `ghost_height_px` while skipping ghost blocks that fall past the bottom of the viewport, keeping per-frame rendering strictly `O(viewport)` even when dragging many blocks at once.
4. **Drop release (`BlockDragRelease`):**
   - `commit_block_drag_move` applies `doc.move_blocks(...)` atomically.
   - `MotionClock` clears the drag parting immediately (because the live block now occupies that exact pocket height!) and triggers a yellow `ActionChange` flash over the landed block(s).

#### Eliminating drag-and-drop oscillation by construction (Rule 1)

A classic drag-and-drop bug happens when opening a pocket pushes blocks downward, which shifts their `VisibleBlockRect.y` across the pointer's Y coordinate and causes `drop_idx` to flicker endlessly between `i` and `i + 1`.

**Invariant:** `LiveTabModel::compute_block_drop_target(local_y, total_blocks)` MUST read **unparted rest geometry** (`doc.block_y_offset(i) + DOCUMENT_TOP_PADDING_PX - scroll_y`), NEVER the optically parted `block_y_f32`. Because parting offsets exist strictly inside the optical render pass (`render_visible_blocks`), pointer hit-testing is mathematically decoupled from visual easing and oscillation is impossible.

## 8. Unified non-fullscreen block-type picker popup (zero parallel mechanisms)

Currently Folio has three separate UI paths for choosing a block type:

1. `+` Insert bar (`ActiveOverlay::InsertPicker`) -> uses `view_block_selector` (auto-focused fuzzy search + 2-column grid with icons + `Heading ▾`, `Alert ▾`, `Script ▾` dropdowns).
2. Left gripper (`ActiveOverlay::BlockMenu`) -> embeds the same `view_block_selector` below Duplicate/Delete/Flags.
3. Inline `/` slash command (`slash_autocomplete.rs`) -> renders a separate flat vertical list (`AutocompletePayload::BlockTypes`) with no grid and no grouped dropdowns when empty.
4. Prototype `Ctrl+/` (`wordstar_wheel.rs`) -> rendered a separate fullscreen-backdrop modal list.

### Single authoritative design

All four entry points unify onto **one component**: `view_block_selector` in `crates/folio-ui/src/app/overlays.rs`, backed by `crates/folio-ui/src/block_picker.rs`.

| Entry point | Overlay variant | Anchor position | Search query source | Empty-query body | Non-empty query body |
|---|---|---|---|---|---|
| `+` Insert bar | `ActiveOverlay::BlockTypePopover(Insert { insert_at })` | Clicked `+` bar (`UnclampedPin::clamped`) | Auto-focused `text_input` inside popover | 2-column icon grid + `Heading ▾`, `Alert ▾`, `Script ▾` dropdowns | Fuzzy-ranked icon rows (`nucleo-matcher` + frecency) |
| Left Gripper | `ActiveOverlay::BlockMenu` | Clicked gripper (`UnclampedPin::clamped`) | Auto-focused `text_input` inside popover | Block actions header + identical 2-column icon grid + dropdowns | Block actions header + identical fuzzy-ranked icon rows |
| `Ctrl+/` (Grammar & global shortcut) | `ActiveOverlay::BlockTypePopover(Convert { targets })` | Caret / active block corner (`UnclampedPin::clamped`, non-fullscreen, no dark backdrop) | Auto-focused `text_input` inside popover | Identical 2-column icon grid + dropdowns (`Turn into` / `Turn N blocks into`) | Identical fuzzy-ranked icon rows |
| Inline `/` at block start | `ActiveOverlay::Autocomplete` (`AutocompleteTrigger::Slash`) | Caret rect (`UnclampedPin::clamped`, non-fullscreen) | Live document text after `/` (editor keeps focus) | Identical 2-column icon grid + dropdowns (`Heading ▾`, `Alert ▾`, `Script ▾` clickable or opened via `Enter` / `Space`) | Identical fuzzy-ranked icon rows as the user types `/h2`, `/quo`, etc. |

Key details of this unification:

- **One layout and icon authority:** Every block type tile renders through `view_block_picker_button` (crisp typographic/vector icon badge + display name) and every multi-variant family (`Heading ▾`, `Alert ▾`, `Script ▾`) renders through `view_block_picker_group` (`PopoverDropdown`).
- **One keyboard navigation authority:** `step_picker_grid` (2D arrow keys when `query` is empty, Up/Down when filtered) and `rank_block_types` (`nucleo-matcher` + shared `block_type_usage` frecency) govern all four entry points identically.
- **No fullscreen takeover:** `Ctrl+/` uses `UnclampedPin::clamped` directly over the document pane with zero fullscreen dark backdrop, matching the exact non-fullscreen card dimensions (`~310 px` wide) of `+` Insert Picker and Block Menu.
- **Consistent Slash dismissal and cleanup:** Selecting a type from inline `/` (whether via a grid tile, a `Heading ▾`/`Alert ▾`/`Script ▾` dropdown option, or typing `/h2` + `Enter`) deletes the `/query` trigger text, converts the block, records frecency usage, and triggers a yellow `ActionChange` flash on the converted block.

## 9. Scaling, contracts, and file-size budgets

1. **`O(viewport)` UI thread guarantee:** Every animation (`BlockPartingMotion`, `CanvasRangeFlash`, `DragGhostSpec`, `CaretGlide`) iterates only visible blocks returned by `doc.visible_blocks(...)` (expanded by `above_px`/`below_px` + `ghost_height_px`). Zero `O(B)` document scans occur on keystroke, drag move, or frame tick.
2. **Zero idle CPU:** `MotionClock::has_active()` gates `iced::window::frames()`. The `180 ms` `Ctrl` dwell timer uses a single one-shot Iced `Subscription::run_with(epoch, ...)` (identical to `FocusVeilDeadlineKey` in `motion_ops.rs`) that fires once and terminates cleanly.
3. **Contracts (`check_invariants`):**
   - `MotionClock::check_invariants()` asserts finite pixel offsets, bounded `CanvasRangeFlash` progress in `[0.0, 1.0]`, bounded active parting gap count, and `last_frame.is_none()` when settled.
   - `LiveTabModel` / `FolioApp::check_internal_invariants()` asserts `selected_blocks` indices are in-bounds and that `ActiveOverlay::BlockTypePopover` / `Autocomplete` never coexists with any other overlay or active drag.
4. **Module organization (`<= 1,500` lines per file in `crates/*/src/`):**
   - `crates/folio-ui/src/render_list/mod.rs` is already at `1,402` lines, so new drag-ghost rendering and range-flash helpers go into a dedicated `crates/folio-ui/src/render_list/motion_effects.rs` submodule.
   - WordStar grammar state, command mapping, and perimeter rail rendering live in dedicated modules: `crates/folio-ui/src/wordstar_grammar.rs` (pure state + command logic, unit-testable without a window) and `crates/folio-ui/src/app/wordstar_view.rs` (Iced perimeter rails + light paper veil).

## 10. Three-tier verification plan

Following Folio's Level 3 cumulative testing ladder (`AGENTS.md` and `spec-driven-development`), every feature ticket updates RED specs across all active layers before writing production code:

| Tier | Target | What RED tests prove before implementation |
|---|---|---|
| **Tier 1 (Unit, Contracts, Stateless PBT)** | `folio-core` + `folio-ui` pure modules (`wordstar_grammar.rs`, `motion.rs`, `block_picker.rs`, `render_list`) | 1. Pure WordStar chord mapping for Minimal vs Extended, `Shift` promotion, and selection-verb visibility.<br>2. Delta calculation PBT: arbitrary `(before, after)` cursor/selection pairs classify 1-char vs `> 1 char`, compute exact set-difference `SelectionDeltaCrossfade`, and never flash on selection shrink.<br>3. `BlockPartingMotion` + drag-ghost geometry PBT: `compute_block_drop_target` on rest coordinates is invariant to parting offsets (zero oscillation), and `y_offset_for` is finite and monotonic outside collapsed source blocks.<br>4. Subpixel `resolve_glyph_bg` tests verifying `SelectionDeltaCrossfade` equals `flash_yellow` at `p = 1.0` and exact `palette.selection` at `p = 0.0`.<br>5. `MotionClock::check_invariants()` proving every flash/glide/parting tween reaches settled state (`has_active() == false`) in bounded time. |
| **Tier 2 Layer 1 (Stateful Model Checker)** | `crates/folio-ui/tests/ui_stateful_pbt/` (`model.rs`, `actions.rs`, `executor*.rs`, `oracles.rs`) | 1. Add `KeymapMode::WordStar` to `ReferenceUiModel` and `UiAction` (left-hand motions, `Shift` selection + whole-block auto-promotion/demotion, right-hand verbs, `Ctrl+/` convert picker).<br>2. Verify `block_id_oracle` preserves `uid -> BlockId` bijection across `Ctrl+O`/`Ctrl+L` multi-block moves, `Ctrl+J` duplicates, `Ctrl+/` conversions, and drag-and-drop moves.<br>3. Verify `ActiveOverlay` mutual exclusion and cleanup invariants for `BlockTypePopover` (`Insert` and `Convert`) and unified inline `/`. |
| **Tier 2 Layer 2 (Headless View Simulator)** | `crates/folio-ui/tests/ui_stateful_pbt/layer2.rs` (`iced_test::Simulator`) | 1. Selecting `WordStar` in `Settings -> Writing -> Keymap` persists cleanly.<br>2. Opening inline `/`, `Ctrl+/`, `+` Insert, and Gripper `Turn into` all render the shared 2-column grid + `Heading ▾` / `Alert ▾` / `Script ▾` dropdown IDs (`block-picker-group-heading`, etc.) and fuzzy-filter identically.<br>3. Holding `Ctrl` past `180 ms` renders the perimeter rails with yellow motion styling, adding `Shift` flips them to blue while revealing keycap+icon formatting pills when text is selected, and clicking action buttons on the rail executes their commands directly. |
| **Mutation hardening (`cargo mutate`)** | `wordstar_grammar.rs`, `motion.rs`, `block_picker.rs`, `block_edit_ops.rs` | Run `cargo mutate --diff main` plus targeted semantic mutants (dropping `> 1 char` threshold check, hit-testing parted Y instead of rest Y, breaking slash grid dropdown unification, skipping `selected_blocks` promotion) with zero unexplained survivors. |
| **Tier 3 (Headless Sway Visual QA)** | 1 or 2 `gemini-4-hydrogen` (`medium`) subagents | Visually inspect all four themes (Paper Light, Warm Sepia, Dark Ink, OLED Black): light paper veil legibility, blue vs yellow semantic clarity, icon-only formatting pills, yellow-to-blue selection delta crossfade, action change flash, drag-and-drop ghost inside parted gap, and identical non-fullscreen block picker across `+`, Gripper, `/`, and `Ctrl+/`. |

## 11. Implementation roadmap (GitHub epic and sub-issues)

Once open design forks in Section 12 are settled, track implementation on `alexispurslane/folio` as one parent `epic` issue with five ordered sub-issues:

1. **Sub-issue 1: Unified non-fullscreen `BlockTypeSelector` across `+`, Gripper, inline `/`, and `Ctrl+/`.**
   Merge `InsertPicker` and `Ctrl+/` into `ActiveOverlay::BlockTypePopover`, refactor `slash_autocomplete.rs` to render the shared 2-column icon grid + `Heading ▾` / `Alert ▾` / `Script ▾` dropdowns when empty and fuzzy list when typing, and add the crisp strikethrough icon helper shared with `selection_toolbar.rs`.
2. **Sub-issue 2: Unified optical motion grammar (`CanvasRangeFlash`, exaggerated `> 1 char` caret glide, yellow-to-blue selection crossfade, action change flash).**
   Add `CanvasRangeFlash` and `CARET_GLIDE_MACRO_MS` to `MotionClock` and `render_list/motion_effects.rs` with LCD-safe `resolve_glyph_bg` blending across all keymaps.
3. **Sub-issue 3: Drag-and-drop block ghost preview and automatic eased block parting.**
   Generalize `BlockPartingMotion` to easing gaps + source collapse, render the translucent dragged-block ghost directly below the blue `drop_indicator` line, and enforce unparted rest-geometry hit-testing.
4. **Sub-issue 4: First-class `KeymapMode::WordStar` and perimeter rail HUD (`WordStarGrammarState`, `wordstar_view.rs`).**
   Port the finalized two-handed grammar from `examples/wordstar_wheel.rs` into `folio-core` / `folio-ui` with the lighter paper veil (`0.24`), swapped Blue (selection) / Yellow (motion + change flash) / Teal (structural) palette, icon-only formatting pills, `180 ms` dwell, and `Settings -> Writing` controls.
5. **Sub-issue 5: Full Tier 2 stress verification, `cargo mutate` hardening, and Tier 3 headless Sway visual QA.**

## 12. Decisions settled with the user

All design forks are settled:

1. **Modifier separation in `KeymapMode::WordStar`:** `Ctrl` owns all text-editing grammar commands, `Alt` owns all application-level commands (`Alt+Shift+P` Command Palette, `Alt+S` Save, `Alt+Shift+S` Save As, `Alt+Shift+B` Workbench, `Alt+F` Search, `Alt+.` Unicode picker, `Alt+Q` Quit), and `Super` stays free for the Linux window manager.
2. **Strikethrough keycap:** `H` (next to `J`, `K`, `U`, `I` on the right hand, avoiding zoom conflicts).
3. **Formatting pill display:** Small keycap + icon (`[B] B`, `[I] I`, `[U] U`, `[H] S`, `[K] Link icon`) for visual speed and consistent chord discoverability on dwell.
4. **Multi-block drag ghost height:** Render all dragged blocks at full natural height inside the opened insertion pocket (viewport-culled in `O(viewport)`) so the drop preview is always 1:1 with the real blocks.
5. **Two-fisted mouse clicking on Action Deck buttons:** Every action button inside each unified rail background highlights individually on pointer hover and fires on left click without stealing editor focus or dropping the active selection.
