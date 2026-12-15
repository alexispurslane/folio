---
id: fol-3ouc
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 2
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, audit-06]
---
# Fix SharedBlockCache write-lock spin, parallel Markdown parser in paginator.rs, and minor folio-typo edge cases

Audit 06 TYPO-13, TYPO-18, TYPO-19 (docs/audits/2026-12-14/06-typography-fonts-and-pdf.md): Optimize SharedBlockCache eviction spin and full_limit==0 edge case; unify paginator.rs inline Markdown parsing with folio-core and fix title-page overlaps/heading spacing.

