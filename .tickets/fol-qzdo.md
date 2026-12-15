---
id: fol-qzdo
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 2
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-core, audit-04]
---
# Fix folio-core Unicode ISearch byte offsets, Emacs/smart-typography edge cases, Fountain title keys, link peeling, and secondary parser bugs

Audit 04 F-17, F-18, F-20..F-25 (docs/audits/2026-12-14/04-core-data-and-persistence.md): Fix Unicode case-folding offsets in ISearch; fix kill-line no-ops, smart dash selection eating, O(B log B) word motion, and Shift+PageUp/Down; preserve Fountain title-page keys; fix smart typography in Table/Callout; fix multi-link peeling and UTF-8 sniffing; fix remaining P2/P3 edge cases.

