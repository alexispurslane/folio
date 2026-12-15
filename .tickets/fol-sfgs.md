---
id: fol-sfgs
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 2
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, testing, cleanup, audit-07, audit-08, audit-01]
---
# Clean up doc_map wall-clock flakes, UI icon HiDPI/fringing, font_preview 4 MiB atlas alloc, build.rs scope, and dead match_review code

Audit 07 P2-1..P2-2, Audit 08 F-11..F-17, Audit 01 F21..F23: Remove wall-clock <250ms flake in doc_map.rs and 30s sleep loop in flush_background_workers_sync; fix icon_svg HiDPI scaling & dark bilinear fringing; stop font_preview allocating 4 MiB GlyphAtlas per miss; narrow build.rs rerun-if-changed; delete dead DocumentMatchMinimap/SpellingMinimap parallel mechanism; cache picker rankings and sync_motion_targets without allocs.

