---
id: fol-7idh
status: closed
deps: [fol-4420, fol-x0vp]
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 2
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, perf, audit-01]
---
# Clean up MotionClock/FocusVeil wake floods, text-only visible_media locking, derived-view single-owner drift, lazy favicons, and fixed 3-slot shell

Audit 01 F14..F18 (docs/audits/2026-12-14/01-scaling-and-app-state.md): Cancel pane animations on tab switch and stop FocusVeilWake floods/re-arming; add O(1) media count so text-only docs skip visible_media lock; route headings/dirty/typography/jump paths through single owners; lazy-load SQLite favicons and offload CitationSearchIndex clones; keep fixed 3-slot main_row in view_base_shell.

