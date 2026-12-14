---
id: fol-r3ij
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, math, audit-06]
---
# Bound math.rs parser recursion depth and fix Unicode binary-minus spacing

Audit 06 TYPO-11 (docs/audits/2026-12-14/06-typography-fonts-and-pdf.md): Deeply nested {, \frac, or \sqrt triggers stack overflow (SIGSEGV). is_spaced_operator checks ASCII "-" after parse_atom converts "-" to Unicode "−", so binary minus never gets spacing.

