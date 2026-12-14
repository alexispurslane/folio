---
id: fol-xsuh
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, layout, audit-06]
---
# Fix CJK spaceless line wrapping and RTL logical-order line breaking in folio-typo

Audit 06 TYPO-06 (docs/audits/2026-12-14/06-typography-fonts-and-pdf.md): build_kp_items emits spaceless CJK paragraphs and long tokens as one indivisible KpItem::Box, and extract_atoms feeds Parley visual LTR clusters into Knuth-Plass, breaking RTL paragraphs backwards and corrupting display_byte_range/caret hit-testing.

