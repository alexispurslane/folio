---
id: fol-shwo
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: feature
priority: 2
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, blocks, metadata, ui]
---
# Allow converting a block to DocumentMetadata with cursor-anchored confirmation popup

Item 5 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. DocumentBuffer::convert_block_type (edits.rs:830) and BlockType::convertible_all() forbid converting an existing block into the singleton DocumentMetadata block.

## Design

Expose DocumentMetadata in Block Menu > Turn into when no DocumentMetadata block exists in the document. Picking it opens a mutually exclusive ActiveOverlay::ConfirmConvertToMetadata popup anchored directly under the cursor using the compact pill/card shape of selection_toolbar.rs:284-302. Add kit::danger_primary_button for a red primary Yes button (pre-selected for Enter) alongside a muted No subtle button (Escape or outside click cancels). Confirming runs one undoable replace_blocks_with_metadata splice that erases the original block and inserts a singleton DocumentMetadata block.

## Acceptance Criteria

Metadata appears in Turn into only when no DocumentMetadata block exists. Choosing it opens the cursor-anchored popup with red pre-selected Yes and muted No. Enter or clicking Yes erases the block and inserts DocumentMetadata. Escape or No leaves the block unchanged. Ctrl+Z restores the original block completely.

