---
id: fol-i5dy
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, screenwriting, pdf, typography]
---
# Embed bundled Courier Prime fonts in exported screenplay PDFs

Item 9 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. encode_pdf_1_4 (screenplay_pdf.rs:1226-1239) emits unembedded Standard-14 /Courier fonts, causing PDF viewers to substitute thin Courier New or Nimbus Mono.

## Design

Expose loaded Courier Prime Regular, Bold, Italic, and Bold Italic TTF bytes from FontLibrary (crates/folio-typo/src/fonts.rs). Read TrueType font metrics with workspace skrifa and embed each used style in encode_pdf_1_4 as a FlateDecode-compressed /FontFile2 stream with /Subtype /TrueType, /WinAnsiEncoding, and 600-unit (10 CPI) widths. Pass FontLibrary's Courier Prime faces from doc_export.rs, keeping Standard-14 fallback only when TTF bytes are absent in minimal tests.

## Acceptance Criteria

Exported screenplay PDFs embed CourierPrime /FontFile2 streams for every used style. pdffonts reports emb: yes for CourierPrime. Visual output matches Folio canvas and Fade In stroke weight with working copy-paste and valid xref offsets.

