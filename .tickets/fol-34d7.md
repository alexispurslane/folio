---
id: fol-34d7
status: closed
deps: []
links: []
created: 2026-12-11T18:19:33Z
type: feature
priority: 1
assignee: Alexis Purslane
---
# Add multi-line growing comment box and per-flag comment chains

Target: v0.3.1 (after v0.3.0 release).

Approved hybrid design from Alexis:
1. Chains per flag on one block: One chronological comment chain per distinct flag bitset on a block, stored in the existing flat BlockComment list and serialized as repeated `<!-- folio:comment <flag>: ... -->` lines.
2. Turn metadata: Optional short author label per turn (omitted when blank in JSON and Markdown, written as `@Author` in Markdown when set), preparing for reviewer-and-author critique exchanges while keeping solo notes clean.
3. Hover and expand behavior: Hover fans out compact two-line summary cards per flag chain with a turn count; clicking a card opens the full chain card with all turns and the growing multi-line reply box at the bottom.
4. Multi-line text box: Replace Iced single-line text_input with wrapping text_editor (Wrapping::Word) growing vertically from ~56 px up to 220 px before scrolling inside the right margin gutter. Enter inserts a newline; Ctrl+Enter or Cmd+Enter saves; Escape cancels.

