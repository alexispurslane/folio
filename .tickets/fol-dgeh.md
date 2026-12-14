---
id: fol-dgeh
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-core, perf, audit-04]
---
# Eliminate O(N^2) unclosed-opener parsing hangs in inline Markdown, Fountain, and FDX

Audit 04 F-04 (docs/audits/2026-12-14/04-core-data-and-persistence.md): Repeated unclosed <u>, [, [@, <, and Fountain [[ openers rescan to EOF on every opener, causing O(N^2) CPU freezes on single blocks or large scripts.

