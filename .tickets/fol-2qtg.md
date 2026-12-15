---
id: fol-2qtg
status: closed
deps: [fol-4420]
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, perf, scaling, audit-01]
---
# Eliminate UI-thread O(B) scans and per-frame view/MotionFrame allocations across app modules

Audit 01 F04, F05, F07, F08, F10, F11 (docs/audits/2026-12-14/01-scaling-and-app-state.md): Remove O(B log B) scans in focus_filter.rs and entities_inspector.rs, stop sync_metadata_abstract_editors cloning 13 strings on every MotionFrame, guard SpellUpdated/refresh_active_doc_map when outline_open is false, offload blocking publish/media/autosave I/O, and remove O(E*O) citation scans and per-frame FST suggest calls in inspector_view.rs.

