---
id: fol-gld7
status: closed
deps: []
links: []
created: 2026-12-10T16:27:01Z
type: bug
priority: 2
assignee: Alexis Purslane
---
# Fix one-glyph rightward offset on focused search highlight in editor

During headless Sway QA on manuscript.md, focusing search match 1/5 on The Starting Point highlighted 'henomenology ' (shifted right by one glyph) instead of 'phenomenology'. Investigate raw-range to shaped-glyph X mapping on that paragraph.


## Notes

**2026-12-14T21:53:12Z**

Audit 03 (R-03, P1): Three active search-highlight defects: (1) emit_live_prose_line and render_framed_editable_block omit search/spell highlights from glyph bg, stamping opaque boxes over highlighted letters; (2) DisplayProjection::raw_to_display lacks a verbatim vs replacement tag and shifts same-length replacement segments rightward by +1 byte; (3) SearchHighlightOverlay lacks a doc_version guard against async edits. See docs/audits/2026-12-14/03-rendering-and-geometry.md.
