---
id: fol-4zh5
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, screenwriting, pdf]
---
# Render 'N.' page numbers on all exported screenplay PDF body pages except title page

Item 10 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. encode_pdf_1_4 (screenplay_pdf.rs:1197-1200) skips body_idx == 0 with (body_idx >= 1).then_some(body_idx + 1), omitting '1.' on body page 1 compared to Fade In PDF exports.

## Design

Pass Some(body_idx + 1) to render_page_stream for every body page (1., 2., 3., ...) while keeping None on the title page. Verify top-right header coordinates (right_edge_x and header_y) and rendered visibility against a Fade In PDF export.

## Acceptance Criteria

Title page has no page number. Every body page starting with body page 1 renders its top-right 'N.' page number ('1.', '2.', ...) in 12 pt Courier Prime with no overlap against body text.

