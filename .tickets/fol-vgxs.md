---
id: fol-vgxs
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, screenwriting, import]
---
# Add Fountain and Fade In script import alongside existing exporters

Item 3 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. Folio has no .fadein importer, File > Open rejects binary ZIP archives, and the File menu has Export without an Import submenu.

## Design

Add crates/folio-core/src/script_io/fadein.rs to unpack document.xml from .fadein ZIP archives with existing flate2 (Store and Deflate, size-capped) and parse Open Screenplay Format XML into flat BlockData::Script, DocumentMetadata, inline Markdown, Dual Dialogue, Omitted flags, and BlockAnnotations. Add load_document_from_bytes_checked in widgets.rs, add .fadein to pick_open_document_path and strip_document_extension, and add File > Import submenu plus Command Palette entries for Fountain, Fade In, and Final Draft. Open imported scripts as new unsaved Folio tabs.

## Acceptance Criteria

File > Import lists Fountain (.fountain), Fade In (.fadein), and Final Draft (.fdx). Opening .fadein or .fountain via File > Import, File > Open, drag-and-drop, or CLI creates an editable tab preserving screenplay blocks, Dual Dialogue, inline styles, title page metadata, and notes. Malformed ZIP or XML returns a clean error toast.

