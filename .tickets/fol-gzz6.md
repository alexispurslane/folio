---
id: fol-gzz6
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 2
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, rendering, perf, audit-03]
---
# Fix GPU PaneGpuSlot VRAM leak, wavy underline/emoji dimming, cpu_doc scroll tiling, caret X jump, video security, and render_list hot-path allocs

Audit 03 R-10..R-13, R-15..R-17 (docs/audits/2026-12-14/03-rendering-and-geometry.md): Reclaim PaneGpuSlot VRAM and remove hardcoded 2048 atlas check; fix wavy underline clipping/phase and dimmed color emojis; clamp scroll_y in cpu_doc strip tiling; fix vertical caret X jump and Shift+click anchor; prevent ffmpeg flag injection and reduce 62 MB/s frame churn; remove per-frame image_dimensions clone, Aho-Corasick rebuild, and O(L) numbered_ordinal scan.

