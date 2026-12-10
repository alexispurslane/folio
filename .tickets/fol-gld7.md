---
id: fol-gld7
status: open
deps: []
links: []
created: 2026-12-10T16:27:01Z
type: bug
priority: 2
assignee: Alexis Purslane
---
# Fix one-glyph rightward offset on focused search highlight in editor

During headless Sway QA on manuscript.md, focusing search match 1/5 on The Starting Point highlighted 'henomenology ' (shifted right by one glyph) instead of 'phenomenology'. Investigate raw-range to shaped-glyph X mapping on that paragraph.

