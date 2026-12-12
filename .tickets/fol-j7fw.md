---
id: fol-j7fw
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, spelling, typography]
---
# Render autocorrect ghost arrow independently of the active document font

Item 2 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. ActiveWordGhost::display_ghost_text prepends U+2192 and emit_active_word_ghost shapes it with params.typo (decorations.rs:401-480), so the arrow disappears in fonts without that glyph.

## Design

Separate the autocorrect arrow from the replacement word. Draw the arrow via the bundled Inter UI font or crisp vector quads in QuadSink sized to font_size_px, then lay out the replacement word in params.typo immediately to its right inside the ghost pill.

## Acceptance Criteria

The autocorrect ghost arrow renders visibly in all seven bundled ArticleFont presets including Courier Prime and STIX Two Text. Completion ghosts keep no arrow. Unit tests verify non-zero arrow quad emission across every preset.

