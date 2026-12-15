---
id: fol-0vou
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, perf, audit-06]
---
# Fix Knuth-Plass hanging-indent/NaN/wrap-space bugs, inner-loop allocations, emoji 4x HiDPI duplication, and block_raster matrices

Audit 06 TYPO-07, TYPO-08, TYPO-10, TYPO-12 (docs/audits/2026-12-14/06-typography-fonts-and-pdf.md): Fix hanging-indent pruning, NaN/Inf costs, lost wrap-space carets, and variable-font hyphen width; remove per-cluster/per-word heap allocations and multi-MB .to_vec() copies in layout.rs; fix color emoji 4x HiDPI duplication and COLR/CPAL/Bgra handling; fix LaTeX matrices, canvas clipping, and table inline math in block_raster.rs.

