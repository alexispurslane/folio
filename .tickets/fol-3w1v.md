---
id: fol-3w1v
status: closed
deps: [fol-i5dy, fol-4zh5]
links: []
created: 2026-12-12T16:15:28Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, screenwriting, pagination, performance]
---
# Show export-accurate PDF page-break guides automatically on contiguous screenplay blocks

Item 8 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. SoftPageBreakTracker (render_list/screenplay.rs:361-425) is hidden by default and estimates breaks from canvas height instead of exported PDF pagination.

## Design

Refactor PdfPaginator in crates/folio-typo/src/screenplay_pdf.rs to run over DocumentSnapshot and emit ScreenplayPageBreakMap anchors tagged with (block_idx, line_fraction, page_num) for each maximal contiguous run of BlockData::Script blocks. Execute this pass off the UI thread via DocumentIndexHub and WorkerEvent. In render_list, look up visible anchors in O(log P) and display subtle page-break guides automatically on multi-page contiguous screenplay runs unless explicitly hidden. Feed the same exact PDF page count to the status bar.

## Acceptance Criteria

Contiguous multi-page screenplay runs automatically show subtle Page N guides matching export_screenplay_pdf break locations (including keep-with-next, MORE/CONT'D splits, Dual Dialogue, and Omitted blocks). Non-script prose stays clean. Status bar page count matches exported PDF body pages. UI frames stay O(log B + viewport_blocks).

