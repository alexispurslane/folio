---
id: fol-6a48
status: closed
deps: [fol-urnx]
links: []
created: 2026-12-11T15:57:09Z
type: task
priority: 2
assignee: Alexis Purslane
---
# Replace Todo block type with extensible per-block BlockFlagSet and optional notes

Replace BlockData::Todo/BlockType::Todo with BlockFlagSet (BlockFlags bitset + optional per-flag text note) on any Block, with undoable operations, Markdown/Folio round-trip plus legacy Todo migration, subtle amber margin bar, clickable flag note pill, Document Map amber highlight, Block Menu and Command Palette controls.

