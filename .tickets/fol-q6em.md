---
id: fol-q6em
status: closed
deps: [fol-nj5o]
links: []
created: 2026-12-08T17:17:09Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fol-kkg3
---
# DocumentBuffer: persistent rope, block-height tree, undo/redo, snapshots

Implement DocumentBuffer over ropey::Rope with BlockHeightTree (O(log B) height queries), O(1) Arc snapshots, undo/redo, and check_invariants().

