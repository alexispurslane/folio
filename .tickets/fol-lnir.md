---
id: fol-lnir
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, widgets, audit-03, audit-08]
---
# Fix apply_drag_move stale hit-test, PopoverDropdown/BlockPicker keyboard & overflow bugs, minimap hit-test overlap, and build.rs lexer

Audit 03 R-07 & Audit 08 F-07..F-10: Shift visible_blocks after auto-scroll in apply_drag_move; fix PopoverDropdown keyboard scroll, long label overflow, parent-scroll detachment, and Focusable; fix BlockPicker empty-query nav and candidate-list mismatch; fix minimap pill apron overlap and off-by-one window; fix build.rs lexer on br#...#, UTF-8 chars, Rust 2024 use<a >, and non-trailing #[cfg(test)].

