# Design exploration verdicts (2026-12-14)

Durable review log recording Alexis's decisions on all eight interactive HTML design explorations in [docs/design-explorations/2026-12-14](.). No implementation yet.

## Summary

| # | Exploration | Verdict |
|---|---|---|
| 1 | Unified Document panel | Approve Design B (Filter Lens + Doc Map) with exclusive narrow lenses and `Flags` lens |
| 2 | Margin annotations and footnotes | Approve quiet marks, hairlines, paper-surface Tufte sidenotes, inline footnote edit, thread resolution, flag-change dropdown, and Copyeditor's 7-flag ontology. Drop Editorial Review mode and duplicate same-flag threads |
| 3 | Research and citation workbench | Strong approve. Order sidebar left-to-right (`Browser Library` -> `Reading Desk` -> `In Manuscript`), unify passage highlighting with Entities, and use per-paragraph `Insert citation` targets |
| 4 | Screenplay beat board and pacing ribbon | Reject (Too Much) |
| 5 | Focus flow, Bookcraft Studio, and session rhythm | Approve Focus Veil (auto in Focus mode, hides bottom status bar) and Bookcraft Studio popover (remove typography from Settings, add Command Palette trigger). Drop Session Rhythm and titlebar focus toggles |
| 6 | Multi-pane split craft and manuscript binder | Approve draggable split gutters, ghost-sheet drop zones, `▾ N` tab overflow dropdown, and pane `×` close. Drop titlebar split buttons and standalone Binder tab. Sublate Binder into Unified Document Map + Transclusion |
| 7 | Command palette, slash picker, and selection bar | Approve shared floating paper overlay, non-destructive live preview in Command Palette, `/` Slash Picker for block conversion, and offscreen Selection Bar hiding. Drop Command Palette scope-pill bar |
| 8 | Publishing studio and pre-flight proofing | Dramatically simplify inside the existing Publish modal: non-blocking heads-up chip rows above destinations, plus a per-destination browser Preview button rendered from that destination's real compiled driver output |

## 1 / 8: Unified Document panel (Outline, Search, and Spelling)

- Mockup: [01-unified-outline-search-spell.html](01-unified-outline-search-spell.html)
- Related ticket: [fol-8h31](../../../.tickets/fol-8h31.md)
- Verdict: **Approve Design B (Filter Lens + Doc Map) with refinements**
- Decisions:
  - Use **Design B** (persistent search bar plus four-lens strip over `UnifiedDocumentMap`, with the adaptive contextual action band) instead of the three-tab bar.
  - Default lens is `All`, which is the only lens that shows flags, search matches, and spelling/lint issues together.
  - Narrow lenses filter exclusively. When `Matches` is active, show only search matches. When `Issues` is active, show only spelling/lint issues. When `Flags` is active, show only block flags (unlike the mockup, which kept other channels visible).
  - Replace the mockup's `Bookmarked` lens with **`Flags`**, displaying all seven Copyeditor block flags (`Todo`, `Critique`, `Rewrite`, `Query`, `Synopsis`, `Omitted`, `Alt`) in their semantic colors rather than adding a separate bookmark concept.
  - Keep keyboard navigation in the panel, strictly scoped to panel focus so it never conflicts with Hybrid CUA/Emacs or full Emacs keymaps when the document editor has focus.
- Follow-up note: Clear improvement over the current three-tab bar. The missing structural piece was resolved in Design 6's Binder sublation (in-place Hoist, per-chapter word counts matching screenplay 1/8-page section stats, and a smart `+ New Chapter` / `+ New Section` button).

## 2 / 8: Editorial margin annotations, footnotes, and revision notes

- Mockup: [02-margin-annotations-and-revisions.html](02-margin-annotations-and-revisions.html)
- Verdict: **Approve core visual craft, Tufte sidenotes, and Copyeditor's 7-flag ontology**
- Keep:
  - Quiet proofreader marks and 1 px hairlines in place of resting card borders, `+N` badges, and heavy side bars.
  - Tufte sidenotes set directly on the paper surface.
  - Leader line connecting each sidenote to its paragraph block, refined with a clear physical point of contact on the paragraph block so it does not read as a floating line.
  - In-place footnote editing directly in the margin without scrolling the document viewport.
  - Narrow split collapse (edge pips and folded margin slips in narrow panes).
  - Thread resolution (archiving resolved comment threads with undo).
  - Inline flag-change dropdown alongside compose, edit, note, and resolve on each comment chain (matching Folio's existing button-to-dropdown pattern) so a writer can reclassify a chain in one step, such as promoting `Critique` to `Omitted`.
- Drop:
  - Separate Editorial Review mode (keep one unified drafting surface instead of a Drafting vs Editorial Review toggle).
  - Multiple independent comment threads with the same flag type on a single block (keep Folio's existing one-chain-per-flag-set model).
- Finalized flag ontology (Copyeditor's 7-flag set, uniform across long-form fiction, nonfiction, and screenplays):
  - Manuscript-state flags (affect outline, draft rendering, or export):
    - `Synopsis` (`§`, existing bit 2): scene or section summary shown in the Outline.
    - `Omitted` (`₰`, existing bit 3): excluded from exports, pagination, and citations while dimmed in the draft.
    - `Alt` (`‖`, existing bit 4): swappable alternate take or draft variant.
  - Editorial flags (open revision work that never alters export):
    - `Todo` (`^`, existing bit 0): missing work, placeholder, or task.
    - `Critique` (`※`, existing bit 1): general editorial note, reader feedback, tentative cut before omission, and Fountain/FDX note round-trip slot.
    - `Rewrite` (`∿`, new bit 5): prose, pacing, or dialogue pass that needs reworking.
    - `Query` (`?`, new bit 6): fact-check, missing citation, or story continuity check to verify.
  - Keep existing `BlockFlags(u32)` bits `0..4` unchanged and append `Rewrite` (`1 << 5`) and `Query` (`1 << 6`).

## 3 / 8: Research and citation workbench

- Mockup: [03-citation-and-research-workbench.html](03-citation-and-research-workbench.html)
- Verdict: **Strong approve with tab-order, insertion-target, and Entity-homology refinements**
- Keep:
  - Two-pane `[@` autocomplete popover with left-side fuzzy results (Reading Desk pins ranked first), right-side document-style metadata and excerpt preview, and the `,` shortcut into the inline locator bar (`p.`, `pp.`, `ch.`).
  - Inline citation inspector popover on click, extending Folio's existing hover bibliography preview and sharing one unified interaction model with Design 2's in-place footnote editor (click any semantic inline unit to edit it directly).
  - Three-stage Kanban-style right Sources sidebar (`Browser Library`, `Reading Desk`, `In Manuscript`) and its visual layout.
  - Quiet amber raw-link cue for unenriched browser captures with one-click metadata enrichment.
- Refine:
  - **Left-to-right Kanban tab order:** Order the three sidebar tabs as `Browser Library` -> `Reading Desk` -> `In Manuscript` so pinning moves an item rightward to `Reading Desk` and citing moves it rightward into `In Manuscript`.
  - **Unify passage highlighting with Entities:** Give citations and entities one identical interface and highlight treatment. Clicking a source or entity cycles through its occurrences without separate `Prev` and `Next` buttons, a `Show passages` action highlights every matching paragraph at once (with `Clear highlight` to dismiss), and a separate button opens editing.
  - **Paragraph-target insertion from the sidebar:** Replace the mockup's single highlighted-paragraph insertion cue with a small `Insert citation` box on each paragraph when inserting from the sidebar so the writer clicks the exact target paragraph.

## 4 / 8: Screenplay beat board, index cards, and pacing ribbon

- Mockup: [04-screenplay-beat-board.html](04-screenplay-beat-board.html)
- Verdict: **Reject (Too Much)**
- Notes:
  - Immediately reads as too much chrome, dashboard weight, and scope for Folio's quiet writing surface. Drop the beat board, pacing ribbon, and view switcher.

## 5 / 8: Calm focus flow, Bookcraft Studio, and session rhythm

- Mockup: [05-focus-flow-and-session-rhythm.html](05-focus-flow-and-session-rhythm.html)
- Verdict: **Approve Focus Veil and Bookcraft Studio popover. Drop Session Rhythm and titlebar focus toggles**
- Keep:
  - **Focus Veil:** Enable automatically whenever Folio is in Focus (non-Workbench) mode, with a setting to turn it off. Must also fade and hide the bottom status bar while veiled (requested by Alexis's wife).
  - **Bookcraft Studio floating popover and live margin calipers:** Keep the exact floating layout and transient 1 px measure and hanging-punctuation calipers over the live page. Launch it from a dedicated button on the right side of the titlebar (separate from Settings) and make it activatable via the Command Palette. Remove the typography controls from the Settings modal entirely so Bookcraft Studio is the single owner.
  - **Focus dimming and typewriter animations:** Folio already has `FocusDimmingMode` (Sentence and Paragraph), `FOCUS_LAMP_MS` (160 ms), `typewriter_scroll`, and `SCROLL_GLIDE_MS` (220 ms). Verify parity and fill any gap if one exists, without placing toggles on the titlebar.
- Drop:
  - Session Rhythm, sprint timer, and bottom word-goal horizon bar (too stressful).
  - Titlebar Focus Spotlight (`Off / Paragraph / Sentence`) and Typewriter toggles.

## 6 / 8: Multi-pane split craft and manuscript binder

- Mockup: [06-multi-pane-and-manuscript-binder.html](06-multi-pane-and-manuscript-binder.html)
- Verdict: **Approve split-pane and tab-overflow craft. Drop titlebar split buttons and standalone Binder tab. Sublate multi-file books into Unified Document Map + Transclusion**
- Keep (split and tab craft):
  - Draggable 8 px split gutter bar between panes (with double-click to reset to 50/50).
  - Spatial drag-and-drop ghost-sheet zones for splitting panes with the mouse.
  - `▾ N` tab overflow dropdown popover instead of scrolling the tab strip.
  - Pane close `×` button that closes the pane and merges its tabs into the remaining pane(s).
  - Put split, swap, equalize, close-pane, and sync-scroll commands in the Command Palette instead of the titlebar.
- Drop:
  - Titlebar Split V, Split H, Swap, Equalize, and Sync Scroll buttons (too much titlebar button clutter).
  - Separate Scrivener-style `Binder` tab and standalone `Compile Preview` mode (no extra manifest or layer outside the document).
- Finalized Binder sublation (Unified Document Map + Transclusion, zero Binder tab or Compile step):
  - **Open Folder as a real master `.md` file:** Opening a folder of `.md` files reuses an existing master `.md` file that transcludes sibling files, or creates a real `<folder-name>.md` containing `![[...]]` blocks in natural sort order and opens only that file. Order, `# Part` headings, and `Omitted` (`₰`) chapters stay plain durable Markdown on disk, and stray notes files never enter the book automatically.
  - **In-place Hoist plus split (`Alt+Click`):** Add an in-place **Hoist** mode in the active tab that narrows the view to one chapter, heading, or transclusion without opening a second tab (works identically for single-file and multi-file books), alongside `Alt+Click` to open in a split pane.
  - **Minimal Unified Document Map additions (reusing existing drag-reorder and `Synopsis` subtitles):**
    - Add per-chapter and per-section word counts in the map, matching Folio's existing 1/8-page section stat treatment for screenplays.
    - Add a smart `+ New Chapter` / `+ New Section` button that detects whether the document is a transcluded metafile (creates a new sibling `.md` file with a section heading and transcludes it) or a unified single file (inserts a new section heading), and in both cases jumps straight to the newly created section.

## 7 / 8: Command palette, slash block picker, and selection bar

- Mockup: [07-command-palette-and-quick-actions.html](07-command-palette-and-quick-actions.html)
- Verdict: **Approve shared paper overlay, live preview in Command Palette, Slash Picker for block conversion, and offscreen Selection Bar hiding. Drop Command Palette scope-pill bar**
- Keep:
  - One shared floating paper overlay component (`elevated_popover_surface`, `faint_seam_h`, `nav_item_style`) across Command Palette, Slash Block Picker, and Selection Bar.
  - Non-destructive live preview in the Command Palette (arrowing over Theme, Font, or Heading candidates previews live with a lighter backdrop scrim. `Enter` applies, `Esc` restores the pre-open snapshot).
  - Caret-anchored `/` Slash Block Picker with live specimen preview for converting a block at the start of a block.
  - Clean offscreen hiding for the Selection Bar when the selection scrolls out of the pane viewport (restoring automatically when scrolled back).
- Drop / Defer:
  - Drop the extra Command Palette scope-pill tab bar (`All`, `>`, `@`, `#`, `Themes`, `Fonts`). Keep only live preview on the existing Command Palette.
  - Keep the Selection Bar's existing inline Link subform. Defer adding `Cite` and `Comment` buttons to the Selection Bar unless clear semantics for the selected span are decided (for example, quoting the selected phrase into a block sidenote or inserting `[@key]` after the selected claim).

## 8 / 8: Editorial publishing studio and pre-flight proofing

- Mockup: [08-publishing-studio-and-proofing.html](08-publishing-studio-and-proofing.html)
- Verdict: **Dramatically simplify inside the existing Publish modal**
- Keep and reshape:
  - **Compact non-blocking heads-up chip rows above the publish destinations:** Display compact summary chips arranged in rows above the list of publish destinations as a calm FYI ("you can publish, here is what you should know"):
    - Warnings (such as unresolved citations or missing alt text).
    - Open block flags (counts by flag type).
    - Misspellings count.
    - Counts for each block type that does not translate cleanly to a target (such as inline math converted to Unicode or rasterized tables).
  - **Per-destination browser Preview button:** Put a `Preview` button on each publish destination that compiles the document through that exact destination's driver, renders the compiled output into a simple temporary HTML page, and opens it in the user's real web browser.
- Drop:
  - Full-canvas Publishing Studio view and five-tab custom Iced proof desk (`Web Essay`, `Substack`, `6x9 Book PDF`, `Screenplay PDF`, `Standard.site Card`).
  - `Fix all` auto-mutation buttons, duplicate metadata forms, and Local Export mixed into the Publish modal.
