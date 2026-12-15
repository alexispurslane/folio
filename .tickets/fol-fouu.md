---
id: fol-fouu
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, folio-ui, fonts, audit-06, audit-03]
---
# Fix Linux fallback cache excluded_files mismatch, invalidation holes, stale ParagraphLayoutEngine para_cache, and temp-file races

Audit 06 TYPO-02, TYPO-03, TYPO-04, TYPO-05 & Audit 03 R-14: Align excluded_canonical between load_bundled_only and finish_background_linux_system_fonts; include nested dirs, XML includes, and generic_aliases in validation stamps; clear ParagraphLayoutEngine::para_cache on SystemFontsReady and batch Collection updates; make cache temp file unique and guard symlink cycles.

