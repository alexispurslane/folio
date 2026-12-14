---
id: fol-uh9y
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, safety, audit-06]
---
# Eliminate unsound unsafe memmap2::Mmap::map on mutable font files

Audit 06 TYPO-01 (docs/audits/2026-12-14/06-typography-fonts-and-pdf.md): FontBytes::from_path and scan_system_files_streaming call unsafe Mmap::map on arbitrary user/system font files without mount-immutability checks (and load_fonts_from_paths triggers fontique mmap), risking SIGBUS/UB if a mutable font file is truncated or overwritten.

