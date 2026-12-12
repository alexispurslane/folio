---
id: fol-wil9
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: feature
priority: 2
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, editor, blocks]
---
# Allow inserting a block at the top of a document

Item 4 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. view_block_insert_bar (workspace_view.rs:470-520) only places the + bar below hovered blocks and InsertPickerState stores after_block, making index 0 unreachable.

## Design

Replace after_block with an explicit insert_at: usize in 0..=block_count across InsertPickerState, Message::OpenInsertPicker, and Message::InsertBlockType. Render the + insert bar above block 0 when hovering its top edge or top margin, dispatching insert_at = 0 while bottom bars pass block_idx + 1.

## Acceptance Criteria

Hovering the top edge of block 0 shows the + bar above block 0. Choosing any block type inserts it at index 0, shifts old block 0 to index 1, focuses the new block, and undoes cleanly with Ctrl+Z.

